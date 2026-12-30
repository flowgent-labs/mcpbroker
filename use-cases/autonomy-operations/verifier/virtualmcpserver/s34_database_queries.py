"""Exercise PostgreSQL over allowlisted native HTTP CONNECT tunnels."""

import json
import os
import ssl
from http.client import HTTPConnection, HTTPSConnection, RemoteDisconnected
from pathlib import Path
from secrets import token_hex
from uuid import uuid4

import yaml

from verifier.context import BaseVerifier, E2EImagesDefinitions, Mcp
from util.host import Host
from util.kubernetes import Kubernetes, ScenarioRelease
from util.opencode_fixture import OpenCodeFixture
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
        fixture = Path(__file__).resolve().parents[2] / "util/connect_forward.py"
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
        self.deploy_broker()
        self.endpoint = self.release.start_forward(f"deployment/{self.broker}", 8080) + "/mcp"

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
        connect = {"listen": "127.0.0.1:8080"}
        relay = {"transport": {"type": "CONNECT", "connect": connect}}
        if role == "--server":
            relay["backends"] = {"static_services": [
                {"name": self.database_name, "kind": "database", "endpoint": f"tcp://{self.authority}"},
            ]}
        else:
            connect["server_endpoint"] = ("http://127.0.0.1:8444" if self.connect_mode == "MTLS"
                                          else f"http://{self.server}:{self.peer_port}")
            relay["bridge"] = {"listen": "127.0.0.1:8080"}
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
            "args": ["-c", "/etc/fixture/relay.json", "relay", role],
            "volumeMounts": [{"name": "config", "mountPath": "/etc/fixture", "readOnly": True}],
        }
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name},
             "data": {"relay.json": json.dumps(config)}},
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

    def deploy_broker(self):
        name = self.broker
        labels = {"app": name}
        manifest, credentials = self.manifest_fixture(self.database_name, self.database_scheme, self.authority)
        catalog = manifest["spec"]["backends"]
        relay, = (backend for backend in catalog["static_services"] if backend["kind"] == "relay")
        tls = catalog["tlss"][relay["tlsRef"]]
        assert relay["tunnel"]["type"] == "CONNECT" and tls["mode"] == self.connect_mode, relay
        scheme = "https" if self.connect_mode == "MTLS" else "http"
        relay["tunnel"]["endpoint"] = f"{scheme}://{self.bridge}:{self.peer_port}"
        volumes = [{"name": "config", "configMap": {"name": name}}]
        mounts = [{"name": "config", "mountPath": "/etc/fixture", "readOnly": True}]
        if self.connect_mode == "MTLS":
            tls.update(caCert="/etc/relay-tls/ca.pem", clientCert="/etc/relay-tls/broker.pem")
            credentials[tls["clientKeyEnv"]] = self.broker_key.read_text()
            volumes.append({"name": "ca", "configMap": {"name": "connect-wire", "items": [
                {"key": "ca.pem", "path": "ca.pem"}, {"key": "broker.pem", "path": "broker.pem"},
            ]}})
            mounts.append({"name": "ca", "mountPath": "/etc/relay-tls", "readOnly": True})
        config = {"server": {"broker": {"bind": "0.0.0.0:8080"}},
                  "logging": {"mode": "JSON", "level": "info,mcpbroker_runtime::pipeline::database::relay=debug"}}
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name},
             "data": {"broker.json": json.dumps(config), "manifest.json": json.dumps(manifest)}},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": name}, "stringData": credentials},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name},
             "spec": {"selector": labels, "ports": [{"port": 8080}]}},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": "relay-server-ingress"},
             "spec": {"podSelector": {"matchLabels": {"app": self.server}}, "policyTypes": ["Ingress"],
                      "ingress": [{"from": [{"podSelector": {"matchLabels": {"app": self.bridge}}}],
                                   "ports": [{"port": self.peer_port}]}]}},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": "relay-bridge-ingress"},
             "spec": {"podSelector": {"matchLabels": {"app": self.bridge}}, "policyTypes": ["Ingress"],
                      "ingress": [{"from": [{"podSelector": {"matchLabels": labels}}],
                                   "ports": [{"port": self.peer_port}]}]}},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                 "automountServiceAccountToken": False,
                 "volumes": volumes,
                 "containers": [{"name": "broker", "image": self.image, "imagePullPolicy": "Never",
                     "args": ["-c", "/etc/fixture/broker.json", "broker", "--manifest", "/etc/fixture/manifest.json"],
                     "envFrom": [{"secretRef": {"name": name}}],
                     "volumeMounts": mounts,
                     "readinessProbe": {"httpGet": {"path": "/healthz", "port": 8080}, "periodSeconds": 1}}],
             }}}},
        )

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
        catalog = spec["backends"]
        for backend in catalog["static_services"]:
            if backend["kind"] != "database":
                continue
            environment = backend["name"].rsplit("_", 1)[-1]
            backend["database"]["endpoint"] = f"{scheme}://{authority}"
            catalog["tlss"][backend["tlsRef"]]["mode"] = "NONE"
            database = f"e2e_autonomy_operations_{name}"
            if environment != "platdev":
                database = f"{database}_{environment}"
            backend["database"]["database"] = database
            credentials[catalog["auths"][backend["authRef"]]["passwordRef"]] = self.passwords[name]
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


class E2ES34DatabaseQueriesVerifier(ConnectDatabaseVerifier):
    connect_mode = "MTLS"
    database_name = "postgres"
    database_scheme = "postgresql"
    database_port = 5432

    def deploy(self, context):
        self.open_release(context)
        self.image = E2EImagesDefinitions.reference("mcpbroker")
        self.release.upload_image(self.image)
        self.passwords = {"postgres": token_hex(18)}
        self.start_database("postgres", E2EImagesDefinitions.reference("postgres"), 5432,
                            {"POSTGRES_USER": "fixture_admin", "POSTGRES_DB": "e2e_autonomy_operations_postgres"}, "POSTGRES_PASSWORD")

    def execute(self, context):
        columns = ["customer_id", "display_name", "status", "version_id"]
        self.step("Query PostgreSQL from OpenCode and verify both rows", OpenCodeFixture.query, context, self.release,
                  f"http://{self.broker}:8080/mcp", "e2e-postgres-query-connect-relay", columns,
                  [{"customer_id": 2, "display_name": "Nguyen", "status": "active", "version_id": 2},
                   {"customer_id": 1, "display_name": "O'Reilly", "status": "active", "version_id": 1}])
        self.step("Verify both mTLS hops and native PostgreSQL TCP payloads", self.verify_connect_traffic, context)
        self.step("Reject missing client certificates and unlisted TCP destinations", self.verify_rejected_destination, context)
        self.step("Discover live PostgreSQL tables and columns", self.verify_postgres_catalog)
        self.step("Read PostgreSQL rows with bound filters and reject a protected table", self.verify_postgres_rows)
        self.step("Verify PostgreSQL routes to each named environment", self.verify_environments)

    def seed_database(self):
        sql = r"""
\getenv reader_password FIXTURE_READER_PASSWORD
CREATE ROLE mcp_reader LOGIN PASSWORD :'reader_password';
CREATE TABLE public.e2e_autonomy_operations_postgres_customers (customer_id int PRIMARY KEY, display_name text, status text, version_id int);
CREATE TABLE public.e2e_autonomy_operations_postgres_orders (order_id int PRIMARY KEY, customer_id int, total numeric);
CREATE TABLE public.e2e_autonomy_operations_postgres_internal_customers (LIKE public.e2e_autonomy_operations_postgres_customers INCLUDING ALL);
INSERT INTO public.e2e_autonomy_operations_postgres_customers VALUES
    (1, 'O''Reilly', 'active', 1), (2, 'Nguyen', 'active', 2), (3, 'Perez', 'inactive', 2);
INSERT INTO public.e2e_autonomy_operations_postgres_orders VALUES (101, 1, 42.50);
INSERT INTO public.e2e_autonomy_operations_postgres_internal_customers VALUES (4, 'private-postgres', 'active', 1);
GRANT SELECT ON public.e2e_autonomy_operations_postgres_customers, public.e2e_autonomy_operations_postgres_orders, public.e2e_autonomy_operations_postgres_internal_customers TO mcp_reader;
\connect postgres
CREATE DATABASE e2e_autonomy_operations_postgres_platsit TEMPLATE e2e_autonomy_operations_postgres;
CREATE DATABASE e2e_autonomy_operations_postgres_platuat TEMPLATE e2e_autonomy_operations_postgres;
\connect e2e_autonomy_operations_postgres_platsit
UPDATE public.e2e_autonomy_operations_postgres_customers SET display_name = 'Customer in SIT' WHERE customer_id = 1;
\connect e2e_autonomy_operations_postgres_platuat
UPDATE public.e2e_autonomy_operations_postgres_customers SET display_name = 'Customer in UAT' WHERE customer_id = 1;
"""
        self.release.cmd("exec", "-i", "deployment/postgres", "--", "sh", "-ec",
                         'PGPASSWORD="$POSTGRES_PASSWORD" psql -X -h 127.0.0.1 '
                         '-U "$POSTGRES_USER" -d "$POSTGRES_DB" -v ON_ERROR_STOP=1', payload=sql)

    def verify_postgres_catalog(self):
        endpoint = self.endpoint
        expected = {f"postgres_{tool}_{environment}" for environment in self.environments
                    for tool in ("list_tables", "describe_table", "select_rows")}
        self.verify_tools(endpoint, expected | {"postgres_result_fixture"})
        tables = Mcp.call(endpoint, "postgres_list_tables_platdev", {"schema": "public"})
        assert {"e2e_autonomy_operations_postgres_customers", "e2e_autonomy_operations_postgres_orders"} <= {row["table_name"] for row in tables}, tables
        columns = Mcp.call(endpoint, "postgres_describe_table_platdev", {"table": "e2e_autonomy_operations_postgres_customers"})
        assert [(row["column_name"], row["data_type"]) for row in columns] == [
            ("customer_id", "integer"), ("display_name", "text"), ("status", "text"), ("version_id", "integer")
        ], columns

    def verify_postgres_rows(self):
        endpoint = self.endpoint
        rows = Mcp.call(endpoint, "postgres_select_rows_platdev", {
            "table": "e2e_autonomy_operations_postgres_customers", "columns": ["customer_id", "status"],
            "filter": {"display_name": "O'Reilly", "status": "active", "version_id": {"gte": 1, "lt": 2}},
        })
        assert rows == [{"customer_id": 1, "status": "active"}], rows
        page = Mcp.call(endpoint, "postgres_select_rows_platdev", {
            "table": "e2e_autonomy_operations_postgres_customers", "columns": ["customer_id"],
            "order_columns": ["version_id", "customer_id"], "order_direction": "desc",
            "offset": 1, "limit": 500,
        })
        assert page == [{"customer_id": 2}, {"customer_id": 1}], page
        result = Mcp.call(endpoint, "postgres_result_fixture")
        assert result == {"rows": [{"customer_id": 1}, {"customer_id": 2}], "rowCount": 2}, result
        self.assert_denied(endpoint, "postgres_select_rows_platdev", {"table": "e2e_autonomy_operations_postgres_internal_customers"}, "SQL ACL denied")

    def verify_environments(self):
        for environment, stage in (("platsit", "SIT"), ("platuat", "UAT")):
            expected = [{"display_name": f"Customer in {stage}"}]
            filters = {"customer_id": 1}
            assert Mcp.call(self.endpoint, f"postgres_select_rows_{environment}", {
                "table": "e2e_autonomy_operations_postgres_customers", "columns": ["display_name"], "filter": filters, "limit": 1,
            }) == expected
