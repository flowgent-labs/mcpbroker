"""Shared native database and CONNECT Relay fixtures for canonical query workflows."""

import json
import os
import ssl
from http.client import HTTPConnection, HTTPSConnection, RemoteDisconnected
from pathlib import Path
from secrets import token_hex
from uuid import uuid4

import yaml

from verifiers.context import BaseVerifier, E2EImagesDefinitions, Mcp
from util.host import Host
from util.backend_catalog import BackendCatalog
from util.managed_vms import ManagedVms
from util.relay import RelayManifest
from util.kubernetes import Kubernetes, ScenarioRelease
from util.tls_fixture import TlsFixture


class DatabaseFixtureVerifier(BaseVerifier):
    def open_release(self, context):
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        self.catalog = context.root.parents[1] / ".agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver"
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.namespace = f"mcpbroker-db-{uuid4().hex[:10]}"
        self.release.open()

    def start_database(self, name, image, port, configuration, admin_password, args=None):
        self.release.upload_image(image)
        labels = {"app": name}
        fields = {admin_password: token_hex(18), "FIXTURE_READER_PASSWORD": self.passwords[name]}
        secret = {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": name}, "stringData": fields}
        container = {
            "name": name, "image": image, "imagePullPolicy": "Never",
            "ports": [{"containerPort": port}],
            "env": [{"name": key, "value": value} for key, value in configuration.items()],
            "envFrom": [{"secretRef": {"name": name}}],
            "readinessProbe": {"tcpSocket": {"port": port}, "periodSeconds": 1},
            "resources": {"requests": {"cpu": "100m", "memory": "128Mi"},
                          "limits": {"cpu": "1", "memory": "1Gi"}},
        }
        if args:
            container["args"] = args
        deployment = {
            "apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
            "spec": {"replicas": 1, "selector": {"matchLabels": labels},
                     "template": {"metadata": {"labels": labels}, "spec": {"containers": [container]}}},
        }
        service = {
            "apiVersion": "v1", "kind": "Service", "metadata": {"name": name},
            "spec": {"selector": labels, "ports": [{"port": port, "targetPort": port}]},
        }
        self.release.apply(secret, deployment, service)
        self.release.cmd("rollout", "status", f"deployment/{name}", "--timeout=240s", timeout=245)

    def close(self):
        if hasattr(self, "release"):
            self.release.close()


class ConnectDatabaseVerifier(DatabaseFixtureVerifier):
    environments = ("platdev", "platsit", "platuat")
    server = "database-relay-server"
    bridge = "database-relay-bridge"
    broker = "database-broker"
    connect_mode = "NONE"

    @property
    def peer_port(self):
        return 8443 if self.connect_mode == "MTLS" else 8081

    def init(self, context):
        self.step("Seed the real database with a read-only account", self.seed_database)
        self.python = E2EImagesDefinitions.reference("python")
        self.release.upload_image(self.python)
        fixture = Path(__file__).with_name("connect_forward.py")
        transport = {"forward.py": fixture.read_text()}
        if self.connect_mode == "MTLS":
            transport.update(self.configure_mtls())
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "connect-wire"}, "data": transport},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": "database-ingress"},
             "spec": {"podSelector": {"matchLabels": {"app": self.database_name}}, "policyTypes": ["Ingress"],
                      "ingress": [{"from": [{"podSelector": {"matchLabels": {"app": self.server}}}],
                                   "ports": [{"port": self.database_port}]}]}},
        )
        self.deploy_relay(self.server, "--server")
        self.deploy_relay(self.bridge, "--bridge")
        self.step("Reconcile the database VMS into a Broker Deployment", self.deploy_broker, context)

    def configure_mtls(self):
        work = self.release.work
        self.ca, _, self.broker_cert, self.broker_key = TlsFixture.create(work, dns_names=(self.bridge, self.server))
        self.bridge_cert, self.bridge_key = TlsFixture.issue_client(work, self.ca, "bridge-client", "Bridge fixture")
        self.release.apply(
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "relay-server-tls"},
             "stringData": {"tls.crt": (work / "cert.pem").read_text(), "tls.key": (work / "key.pem").read_text()}},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "relay-bridge-client-tls"},
             "stringData": {"tls.crt": self.bridge_cert.read_text(), "tls.key": self.bridge_key.read_text()}},
        )
        return {"ca.pem": self.ca.read_text(), "broker.pem": self.broker_cert.read_text()}

    def deploy_relay(self, name, role):
        labels = {"app": name}
        relay = {"bridge": {"listen": "127.0.0.1:8080"}}
        peer = "http://127.0.0.1:8080"
        if role == "--server":
            relay["backends"] = [
                {"name": self.database_name, "kind": "database", "endpoint": f"tcp://{self.authority}"},
            ]
        else:
            peer = ("http://127.0.0.1:8444" if self.connect_mode == "MTLS"
                    else f"http://{self.server}:{self.peer_port}")
        config = {
            "logging": {"mode": "JSON", "level": "info,mcpbroker_relay::transport=debug"},
            "relayer": relay,
        }
        volumes = [{"name": "fixture", "configMap": {"name": "connect-wire"}},
                   {"name": "config", "configMap": {"name": name}}]
        audit = {
            "name": "tunnel", "image": self.python, "imagePullPolicy": "Never",
            "command": ["python", "-B", "/fixture/forward.py"],
            "env": [{"name": "CONNECT_MODE", "value": self.connect_mode}],
            "readinessProbe": {"tcpSocket": {"port": self.peer_port}, "periodSeconds": 1},
            "volumeMounts": [{"name": "fixture", "mountPath": "/fixture", "readOnly": True}],
        }
        if self.connect_mode == "MTLS":
            volumes.append({"name": "tls", "secret": {"secretName": "relay-server-tls"}})
            audit["volumeMounts"].append({"name": "tls", "mountPath": "/etc/tls", "readOnly": True})
            if role == "--bridge":
                audit["env"].append({"name": "CONNECT_MTLS_PEER", "value": self.server})
                volumes.append({"name": "client", "secret": {"secretName": "relay-bridge-client-tls"}})
                audit["volumeMounts"].append({"name": "client", "mountPath": "/etc/client", "readOnly": True})
        relay_container = {
            "name": "relay", "image": self.image, "imagePullPolicy": "Never",
            "args": ["-c", "/etc/fixture/relay.json", "relay", role, "-f", "/etc/fixture/relay.vms.json"],
            "volumeMounts": [{"name": "config", "mountPath": "/etc/fixture", "readOnly": True}],
        }
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name},
             "data": {"relay.json": json.dumps(config),
                      "relay.vms.json": json.dumps(RelayManifest.definition(peer, kind="CONNECT", mode="NONE"))}},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name},
             "spec": {"selector": labels, "ports": [{"port": self.peer_port}]}},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels},
                 "spec": {"automountServiceAccountToken": False, "containers": [relay_container, audit],
                          "volumes": volumes}}}},
        )
        self.release.cmd("rollout", "status", f"deployment/{name}", "--timeout=90s", timeout=95)

    @property
    def authority(self):
        return f"{self.database_name}:{self.database_port}"

    def deploy_broker(self, context):
        manifest, credentials = self.manifest_fixture(self.database_name, self.database_scheme, self.authority)
        manifest["metadata"]["name"] = self.broker
        catalog = manifest["spec"]
        relay, = (backend for backend in catalog["backends"] if backend["kind"] == "relay")
        tls = BackendCatalog.profile(catalog, relay, "tls")
        assert relay["tunnel"]["type"] == "CONNECT" and tls["mode"] == self.connect_mode, relay
        scheme = "https" if self.connect_mode == "MTLS" else "http"
        relay["tunnel"]["endpoint"] = f"{scheme}://{self.bridge}:{self.peer_port}"
        if self.connect_mode == "MTLS":
            tls.update(caCert=self.ca.read_text(), clientCert=self.broker_cert.read_text())
            credentials[tls["clientKey"]] = self.broker_key.read_text()
        self.release.apply(
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": "relay-server-ingress"},
             "spec": {"podSelector": {"matchLabels": {"app": self.server}}, "policyTypes": ["Ingress"],
                      "ingress": [{"from": [{"podSelector": {"matchLabels": {"app": self.bridge}}}],
                                   "ports": [{"port": self.peer_port}]}]}},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": "relay-bridge-ingress"},
             "spec": {"podSelector": {"matchLabels": {"app": self.bridge}}, "policyTypes": ["Ingress"],
                      "ingress": [{"from": [{"podSelector": {"matchLabels": {"mcpbroker/virtual-server": self.broker}}}],
                                   "ports": [{"port": self.peer_port}]}]}},
        )
        manager = ManagedVms(context, self.release, self.image,
                             log_level="info,mcpbroker_runtime::pipeline::database::relay=debug")
        self.endpoint = manager.register(manifest, credentials)
        self.cluster_endpoint = manager.cluster_endpoint(self.broker)

    def forward_listener(self, workload, port):
        return Host.service(["kubectl", "--context", Kubernetes.context, "-n", self.release.namespace,
                             "port-forward", f"deployment/{workload}", f"{port}:{self.peer_port}"], port)

    def verify_rejected_destination(self, context):
        anonymous = {}
        if self.connect_mode == "MTLS":
            trust = ssl.create_default_context(cafile=self.ca)
            for workload in (self.bridge, self.server):
                port = Host.available_port()
                with self.forward_listener(workload, port):
                    socket = HTTPSConnection("127.0.0.1", port, timeout=5, context=trust)
                    try:
                        socket.request("CONNECT", self.authority)
                        socket.getresponse()
                    except (ssl.SSLError, RemoteDisconnected, ConnectionResetError) as error:
                        anonymous[workload] = type(error).__name__
                    else:
                        raise AssertionError(f"{workload} allowed CONNECT without a client certificate")
                    finally:
                        socket.close()
        port = Host.available_port()
        with self.forward_listener(self.server, port):
            if self.connect_mode == "MTLS":
                trust = ssl.create_default_context(cafile=self.ca)
                trust.load_cert_chain(self.bridge_cert, self.bridge_key)
                request = HTTPSConnection("127.0.0.1", port, timeout=5, context=trust)
            else:
                request = HTTPConnection("127.0.0.1", port, timeout=5)
            try:
                request.request("CONNECT", f"{self.database_name}:1")
                denied = request.getresponse().status
                assert denied == 403, "Unlisted CONNECT authority must be denied"
            finally:
                request.close()
        (context.evidence / "connect-rejections.json").write_text(json.dumps({
            "mode": self.connect_mode, "missingClientCertificate": anonymous, "unlistedAuthorityStatus": denied,
        }, indent=2) + "\n")

    def manifest_fixture(self, name, scheme, authority):
        manifest = yaml.safe_load((self.catalog / f"{name}-query-connect-relay.v1.virtualmcpserver.yaml").read_text())
        spec = manifest["spec"]
        credentials = {}
        catalog = spec
        for backend in catalog["backends"]:
            if backend["kind"] != "database":
                continue
            environment = backend["name"].rsplit("_", 1)[-1]
            backend["database"]["endpoint"] = f"{scheme}://{authority}"
            BackendCatalog.profile(catalog, backend, "tls")["mode"] = "NONE"
            database = f"e2e_autonomy_operations_{name}"
            if environment != "platdev":
                database = f"{database}_{environment}"
            backend["database"]["database"] = database
            credentials[BackendCatalog.profile(catalog, backend, "auth")["passwordRef"]] = self.passwords[name]
        if name == "postgres":
            spec["virtualTools"].append({
                "name": "postgres_result_fixture",
                "pipeline": [
                    {"id": "result", "kind": "sql", "spec": {
                        "backendRef": "postgres_platdev", "sqlAclRef": "table_read",
                        "allowedTables": ["public.e2e_autonomy_operations_postgres_customers"], "allowedColumns": ["customer_id"],
                        "query": "SELECT customer_id FROM public.e2e_autonomy_operations_postgres_customers ORDER BY customer_id LIMIT 2",
                    }},
                    {"id": "done", "kind": "return", "spec": {"from": "$result"}},
                ],
            })
        for tool in spec["virtualTools"]:
            order_columns = tool.get("inputSchema", {}).get("properties", {}).get("order_columns")
            if order_columns:
                order_columns["items"]["enum"].append("customer_id")
            for step in tool["pipeline"]:
                if step["kind"] == "mongo":
                    step["spec"]["allowedCollections"] = ["e2e_autonomy_operations_mongo_customers", "e2e_autonomy_operations_mongo_orders"]
                if step["kind"] == "sql" and step["spec"]["sqlAclRef"] == "table_read":
                    step["spec"]["allowedTables"] = ["public.e2e_autonomy_operations_postgres_customers", "public.e2e_autonomy_operations_postgres_orders"]
        if name == "mongo":
            policy = spec["sqlAcls"][0]
            policy["expr"] = f"({policy['expr']}) && (mongo.limit <= 2 || 'version_id' in mongo.filter_fields)"
        return manifest, credentials

    def verify_connect_traffic(self, context):
        authority = self.authority
        hops = {}
        clients = ("Broker fixture", "Bridge fixture") if self.connect_mode == "MTLS" else (None, None)
        protocols = {"TLSv1.2", "TLSv1.3"} if self.connect_mode == "MTLS" else {"HTTP/1.1"}
        for name, certificate in zip((self.bridge, self.server), clients):
            log = self.release.cmd("logs", f"deployment/{name}", "-c", "tunnel", timeout=30)
            (context.evidence / f"{name}-tunnel.log").write_text(log)
            records = [json.loads(line) for line in log.splitlines() if line.startswith("{")]
            hops[name] = [record for record in records
                          if record.get("method") == "CONNECT" and record["target"] == authority
                          and record["response"] == "HTTP/1.1 200 OK" and record["protocol"] in protocols
                          and record["clientCommonName"] == certificate]
            assert hops[name], (name, authority, records)
        log = self.release.cmd("logs", f"deployment/{self.server}", "-c", "relay", timeout=30)
        (context.evidence / "database-connect-relay.log").write_text(log)
        messages = [json.loads(line) for line in log.splitlines() if line.startswith("{")]
        assert any(entry["fields"].get("authority") == authority
                   and entry["fields"].get("message") == "CONNECT relay TCP connection opened"
                   for entry in messages), authority
        counts = {}
        for direction in ("framed_to_raw", "raw_to_framed"):
            count = sum(entry["fields"]["bytes"] for entry in messages
                        if entry["fields"].get("message") == "CONNECT first TCP payload transferred"
                        and entry["fields"].get("direction") == direction
                        and entry.get("span", {}).get("authority") == authority)
            assert count > 0, (authority, direction)
            counts[direction] = count
        (context.evidence / "database-connect-relay.json").write_text(json.dumps({
            "outcome": "PASS", "mode": self.connect_mode, "target": authority,
            "hops": hops, "firstPayloadBytes": counts,
        }, indent=2))

    @staticmethod
    def verify_tools(endpoint, tools):
        Mcp.rpc(endpoint, "initialize", {"protocolVersion": "2025-03-26", "capabilities": {},
                                         "clientInfo": {"name": "database-e2e", "version": "1"}})
        result = Mcp.rpc(endpoint, "tools/list")["result"]
        assert {item["name"] for item in result["tools"]} == tools, result

    @staticmethod
    def assert_denied(endpoint, tool, arguments, message):
        result = Mcp.rpc(endpoint, "tools/call", {"name": tool, "arguments": arguments})["result"]
        assert result["isError"] and message in result["content"][0]["text"], result
