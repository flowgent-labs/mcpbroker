"""Run canonical native ClickHouse, PostgreSQL, and MongoDB tools over a shared FILE mailbox."""

import json
import os
from contextlib import suppress
from select import select
import subprocess
from time import monotonic
from secrets import token_hex

import yaml

from verifier.context import E2EImagesDefinitions, Mcp
from util.host import Host
from util.kubernetes import Kubernetes
from verifier.virtualmcpserver.s34_database_queries import E2ES34DatabaseQueriesVerifier


class E2ES38FileRelayNativeDatabasesVerifier(E2ES34DatabaseQueriesVerifier):
    def deploy(self, context):
        super().deploy(context)
        self.passwords["clickhouse"] = token_hex(18)
        self.start_database("clickhouse", E2EImagesDefinitions.reference("clickhouse-native"), 9000,
                            {"CLICKHOUSE_USER": "fixture_admin", "CLICKHOUSE_DB": "operations",
                             "CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT": "1"}, "CLICKHOUSE_PASSWORD")
        self.image = os.getenv("MCPBROKER_E2E_NATIVE_DB_IMAGE",
                              E2EImagesDefinitions.reference("mcpbroker"))
        self.release.upload_image(self.image)

    def init(self, context):
        self.relay_psk = token_hex(32)
        self.seed_postgres()
        self.seed_mongo()
        self.seed_clickhouse()
        manifests, credentials, targets = {}, {}, {}
        for name, scheme, port in (("postgres", "postgresql", 5432), ("mongo", "mongodb", 27017),
                                   ("clickhouse", "tcp", 9000)):
            forward = Host.available_port()
            self.release.stack.enter_context(Host.service(
                ["kubectl", "--context", Kubernetes.context, "-n", self.release.namespace,
                 "port-forward", f"deployment/{name}", f"{forward}:{port}"], forward,
            ))
            manifest, login = (self.clickhouse_manifest(forward) if name == "clickhouse"
                               else self.manifest_fixture(name, scheme, forward))
            manifests[name] = manifest
            credentials.update(login)
            for backend in manifest["spec"]["backends"]:
                if backend["kind"] == "database":
                    targets[backend["name"]] = {"kind": "database", "endpoint": f"tcp://127.0.0.1:{forward}"}
                else:
                    backend["tunnel"]["endpoint"] = "http://127.0.0.1:8080/"

        self.mailbox = self.release.work / "mailbox"
        self.mailbox.mkdir(mode=0o700)
        vm_file = {"mbox_vm_path": "/workspace/mailbox", "poll_interval": "15ms",
                   "mode": "PSK", "psk_secret_ref": "relay-file-psk"}
        self.start_host_relay(targets, vm_file, context)
        self.deploy_brokers(manifests, credentials, vm_file)

    def seed_clickhouse(self):
        self.release.cmd("exec", "-i", "deployment/clickhouse", "--", "sh", "-ec",
                         'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD" --multiquery',
                         payload=f"""
CREATE TABLE operations.job_runs (job_name String, status String, version_id UInt64) ENGINE = Memory;
INSERT INTO operations.job_runs VALUES ('settlement', 'failed', 7), ('reconciliation', 'succeeded', 8);
CREATE USER mcp_reader IDENTIFIED WITH sha256_password BY '{self.passwords["clickhouse"]}';
GRANT SELECT ON operations.job_runs TO mcp_reader;
""")

    def clickhouse_manifest(self, port):
        manifest = yaml.safe_load((self.catalog / "clickhouse-native-query.v1.virtualmcpserver.yaml").read_text())
        credentials = {}
        for backend in manifest["spec"]["backends"]:
            if backend["kind"] == "database":
                backend["database"]["endpoint"] = f"tcp://127.0.0.1:{port}"
                credentials[backend["auth"]["passwordRef"]] = self.passwords["clickhouse"]
        return manifest, credentials

    def start_host_relay(self, targets, vm_file, context):
        config = self.release.work / "tcp-relay.json"
        self.relay_config = config
        port = Host.available_port()
        config.write_text(json.dumps({
            "logging": {"mode": "JSON", "level": "info,mcpbroker_relay::transport::file_queue::stream=debug"},
            "mgmt": {"enabled": True, "host": "127.0.0.1", "port": port},
            "relayer": {"backends": targets, "transport": {
                "type": "FILE", "file": {**vm_file, "mbox_host_path": str(self.mailbox)},
            }},
        }))
        self.server_log = context.evidence / "native-file-relay-server.log"
        log = self.release.stack.enter_context(self.server_log.open("w"))
        env = {key: value for key, value in os.environ.items()
               if not key.startswith("MCPBROKER__") and key != "MCP_RELAY_QUEUE_KEY"}
        env["relay-file-psk"] = self.relay_psk
        self.release.stack.enter_context(Host.service(
            [self.binary, "-c", config, "relay", "--server"], port, env=env, log=log, cwd=self.release.work,
        ))

    def deploy_brokers(self, manifests, credentials, vm_file):
        name = "native-file-brokers"
        labels = {"app": name}
        config = {"bridge.json": json.dumps({"relayer": {
            "transport": {"type": "FILE", "file": vm_file},
            "bridge": {"listen": "0.0.0.0:8080", "timeout": "15s"},
        }, "logging": {"level": "info,mcpbroker_relay::transport::file_queue::stream=debug"}})}
        mounts = [{"name": "config", "mountPath": "/etc/fixture", "readOnly": True}]
        def container(role, args, port):
            return {"name": role, "image": self.image, "imagePullPolicy": "Never", "args": args,
                    "readinessProbe": {"httpGet": {"path": "/healthz", "port": port}, "periodSeconds": 1}}
        bridge = container("bridge", ["-c", "/etc/fixture/bridge.json", "relay", "--bridge"], 8080)
        bridge["volumeMounts"] = [*mounts, {"name": "mailbox", "mountPath": "/workspace/mailbox"},
                                  {"name": "relay-psk", "mountPath": "/var/run/secrets/mcpbroker/relay-file-psk",
                                   "readOnly": True}]
        containers = [bridge]
        ports = {}
        for port, (dialect, manifest) in enumerate(manifests.items(), 8081):
            ports[dialect] = port
            config[f"{dialect}.json"] = json.dumps({
                "server": {"broker": {"bind": f"0.0.0.0:{port}"}},
                "logging": {"level": "info,mcpbroker_runtime::pipeline::database::relay=debug"},
            })
            manifest["spec"]["secretRef"] = name
            config[f"{dialect}-manifest.json"] = json.dumps(manifest)
            broker = container(dialect, ["-c", f"/etc/fixture/{dialect}.json", "broker", "--manifest",
                                          f"/etc/fixture/{dialect}-manifest.json"], port)
            broker["volumeMounts"] = [*mounts, {
                "name": "credentials", "mountPath": f"/run/secrets/mcpbroker/broker/{name}.env",
                "subPath": "credentials.env", "readOnly": True,
            }]
            containers.append(broker)
        dotenv = "".join(f"{key}={value}\n" for key, value in {**credentials, "RELAY_PSK": self.relay_psk}.items())
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name}, "data": config},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": name}, "stringData": {"credentials.env": dotenv}},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "relay-file-psk"},
             "stringData": {"key": self.relay_psk}},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": name},
             "spec": {"podSelector": {"matchLabels": labels}, "policyTypes": ["Egress"]}},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                 "automountServiceAccountToken": False,
                 "securityContext": {"runAsUser": os.getuid(), "runAsGroup": os.getgid()},
                 "containers": containers,
                 "volumes": [{"name": "config", "configMap": {"name": name}},
                             {"name": "mailbox", "hostPath": {"path": str(self.mailbox), "type": "Directory"}},
                             {"name": "relay-psk", "secret": {"secretName": "relay-file-psk"}},
                             {"name": "credentials", "secret": {"secretName": name,
                                 "items": [{"key": "credentials.env", "path": "credentials.env"}]}}],
             }}}},
        )
        self.release.cmd("rollout", "status", f"deployment/{name}", "--timeout=240s", timeout=245)
        self.endpoints = {dialect: self.release.start_forward(f"deployment/{name}", port) + "/mcp"
                          for dialect, port in ports.items()}

    def execute(self, context):
        super().execute(context)
        endpoint = self.endpoints["clickhouse"]
        columns = Mcp.call(endpoint, "clickhouse_native_select_columns_platdev", {"table_name": "job_runs"})
        assert [column["name"] for column in columns] == ["job_name", "status", "version_id"], columns
        rows = Mcp.call(endpoint, "clickhouse_native_select_top_platdev", {
            "table_name": "job_runs", "filter": {"status": "failed"}, "limit": 1,
        })
        assert rows == [{"job_name": "settlement", "status": "failed", "version_id": 7}], rows
        opened = {entry["fields"]["backend_ref"] for entry in map(json.loads, self.server_log.read_text().splitlines())
                  if entry.get("fields", {}).get("message") == "FILE relay TCP connection opened"}
        assert {"postgres_platdev", "mongo_platdev", "warehouse_platdev"} <= opened, opened
        queues = {file: (self.mailbox / file).stat().st_size for file in ("app.log", "app.out")}
        assert all(queues.values()), queues
        self.step("Decode the encrypted binary mailbox and follow a live record", self.verify_queue)
        (context.evidence / "native-file-relay.json").write_text(json.dumps({
            "opened_backends": sorted(opened), "mailbox_control_bytes": queues, "clickhouse_rows": rows,
        }, indent=2))

    def verify_queue(self):
        env = {key: value for key, value in os.environ.items()
               if not key.startswith("MCPBROKER__") and key != "MCP_RELAY_QUEUE_KEY"}
        env["relay-file-psk"] = self.relay_psk
        command = [self.binary, "-c", self.relay_config, "console", "relay"]
        requests = self.mailbox / "app.log"
        responses = self.mailbox / "app.out"
        decoded = subprocess.run([*command, "--tail", "1", "--no-follow", responses],
                                 cwd=self.release.work, env=env, check=True, capture_output=True, text=True)
        assert json.loads(decoded.stdout)["jsonrpc"] == "2.0", decoded.stdout
        with subprocess.Popen([*command, "--tail", "1", requests], cwd=self.release.work,
                              env=env, stdout=subprocess.PIPE, bufsize=0) as follower:
            try:
                assert select([follower.stdout], [], [], 20)[0], "relay console did not print its initial record"
                assert json.loads(follower.stdout.readline())["method"] == "relay/tcp/open"
                rows = Mcp.call(self.endpoints["clickhouse"], "clickhouse_native_select_top_platsit",
                                {"table_name": "job_runs", "limit": 1})
                assert rows[0]["job_name"] == "reconciliation", rows
                deadline = monotonic() + 20
                while (remaining := deadline - monotonic()) > 0 and select([follower.stdout], [], [], remaining)[0]:
                    line = follower.stdout.readline()
                    assert line, "relay console exited while following the queue"
                    if json.loads(line)["params"]["backend_ref"] == "warehouse_platsit":
                        break
                else:
                    raise AssertionError("relay console did not follow the ClickHouse connection")
            finally:
                Host.stop(follower)

    def close(self):
        try:
            if hasattr(self, "release") and self.steps and not self.steps[-1]["passed"]:
                with suppress(subprocess.CalledProcessError, subprocess.TimeoutExpired):
                    logs = self.release.cmd("logs", "deployment/native-file-brokers",
                                            "--all-containers", "--prefix", "--tail=100", timeout=15)
                    (self.context.evidence / "native-file-brokers.log").write_text(logs)
        finally:
            super().close()
