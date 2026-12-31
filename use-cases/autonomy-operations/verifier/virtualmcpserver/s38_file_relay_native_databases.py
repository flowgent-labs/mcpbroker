"""Run canonical native ClickHouse TCP tools over a shared FILE mailbox."""

import json
import os
from contextlib import suppress
from pathlib import PurePosixPath
from select import select
import subprocess
from time import monotonic
from secrets import token_hex
from urllib.parse import urlsplit

import yaml

from util.file_relay_evidence import FileRelayEvidence
from util.relay import FileRelayBridge, RelayManifest
from util.backend_catalog import BackendCatalog
from util.managed_vms import ManagedVms
from verifier.context import E2EImagesDefinitions, Mcp
from util.host import Host
from util.kubernetes import Kubernetes
from util.opencode_fixture import OpenCodeFixture
from verifier.virtualmcpserver.s34_database_queries import DatabaseFixtureVerifier


class E2ES38FileRelayNativeDatabasesVerifier(DatabaseFixtureVerifier):
    database = "e2e_autonomy_operations_clickhouse_native"
    table = "e2e_autonomy_operations_clickhouse_native_job_runs"

    def deploy(self, context):
        self.open_release(context)
        self.passwords = {"clickhouse": token_hex(18)}
        self.start_database("clickhouse", E2EImagesDefinitions.reference("clickhouse-native"), 9000,
                            {"CLICKHOUSE_USER": "fixture_admin", "CLICKHOUSE_DB": self.database,
                             "CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT": "1"}, "CLICKHOUSE_PASSWORD")
        self.image = os.getenv("MCPBROKER_E2E_NATIVE_DB_IMAGE",
                              E2EImagesDefinitions.reference("mcpbroker"))
        self.release.upload_image(self.image)

    def init(self, context):
        self.relay_psk = token_hex(32)
        self.seed_clickhouse()
        forward = Host.available_port()
        self.release.stack.enter_context(Host.service(
            ["kubectl", "--context", Kubernetes.context, "-n", self.release.namespace,
             "port-forward", "deployment/clickhouse", f"{forward}:9000"], forward,
        ))
        manifest, credentials = self.clickhouse_manifest(forward)
        relay, tls = FileRelayEvidence.require_psk(manifest)
        self.broker_psk_env = tls["pskSecretRef"]
        vm_path = urlsplit(relay["tunnel"]["endpoint"]).path
        self.mailbox = self.release.work / PurePosixPath(vm_path).name
        self.mailbox.mkdir(mode=0o700)
        self.start_host_relay(vm_path, context)
        self.step("Reconcile the native ClickHouse VMS into a Broker Deployment",
                  self.deploy_broker, context, manifest, credentials, relay, vm_path)

    def seed_clickhouse(self):
        self.release.cmd("exec", "-i", "deployment/clickhouse", "--", "sh", "-ec",
                         'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD" --multiquery',
                         payload=f"""
CREATE TABLE {self.database}.{self.table} (job_name String, status String, version_id UInt64) ENGINE = Memory;
INSERT INTO {self.database}.{self.table} VALUES
    ('retry', 'failed', 7), ('reconciliation', 'succeeded', 8), ('settlement', 'succeeded', 9);
CREATE USER mcp_reader IDENTIFIED WITH sha256_password BY '{self.passwords["clickhouse"]}';
GRANT SELECT ON {self.database}.{self.table} TO mcp_reader;
""")

    def clickhouse_manifest(self, port):
        manifest = yaml.safe_load((self.catalog / "clickhouse-native-query-file-relay.v1.virtualmcpserver.yaml").read_text())
        credentials = {}
        catalog = manifest["spec"]["backends"]
        for backend in catalog["services"]:
            if backend["kind"] == "database":
                backend["database"]["endpoint"] = f"tcp://127.0.0.1:{port}"
                backend["database"]["database"] = self.database
                credentials[BackendCatalog.profile(catalog, backend, "auth")["passwordRef"]] = self.passwords["clickhouse"]
        for tool in manifest["spec"]["virtualTools"]:
            tool["inputSchema"]["properties"]["table_name"]["enum"] = [self.table]
            for step in tool["pipeline"]:
                spec = step["spec"]
                if step["kind"] == "jq":
                    spec["expr"] = spec["expr"].replace("database = 'operations'", f"database = '{self.database}'")
                    spec["expr"] = spec["expr"].replace("FROM operations.", f"FROM {self.database}.")
                if spec.get("sqlAclRef") == "rows_read":
                    spec["allowedTables"] = [f"{self.database}.{self.table}"]
        return manifest, credentials

    def start_host_relay(self, vm_path, context):
        config = self.release.work / "tcp-relay.json"
        self.relay_config = config
        port = Host.available_port()
        config.write_text(json.dumps({
            "logging": {"mode": "JSON", "level": "info,mcpbroker_relay::transport::file_queue::stream=debug"},
            "mgmt": {"enabled": True, "host": "127.0.0.1", "port": port},
            "relayer": {"backends": {"allow_dynamic_service_routing": True, "services": []},
                        "bridge": {"poll_interval": "25ms"}},
        }))
        relay_manifest = RelayManifest.file(config, "file://" + vm_path)
        self.server_log = context.evidence / "native-file-relay-server.log"
        log = self.release.stack.enter_context(self.server_log.open("w"))
        env = self.relay_environment = {key: value for key, value in os.environ.items()
                                        if not key.startswith("MCPBROKER__") and key != "MCP_RELAY_QUEUE_KEY"}
        env["relay-file-psk"] = self.relay_psk
        self.release.stack.enter_context(Host.service(
            [self.binary, "-c", config, "relay", "--server", "-f", relay_manifest, "--mailbox-path", self.mailbox], port, env=env, log=log, cwd=self.release.work,
        ))

    def deploy_broker(self, context, manifest, credentials, relay, vm_path):
        name = manifest["metadata"]["name"]
        self.broker_workload = self.release.workload(name)
        relay["tunnel"]["endpoint"] = FileRelayBridge.deploy(self.release, self.image, self.mailbox, vm_path, self.relay_psk, name)
        manager = ManagedVms(context, self.release, self.image,
                             log_level="info,mcpbroker_runtime::pipeline::database::relay=debug")
        self.endpoint = manager.register(manifest, {**credentials, self.broker_psk_env: self.relay_psk})
        self.cluster_endpoint = manager.cluster_endpoint(name)

    def execute(self, context):
        endpoint = self.endpoint
        columns = ["job_name", "status", "version_id"]
        rows = self.step("Query native ClickHouse over FILE from OpenCode and verify both rows", OpenCodeFixture.query,
                         context, self.release, self.cluster_endpoint,
                         "e2e-clickhouse-native-query-file-relay", columns,
                         [{"job_name": "settlement", "status": "succeeded", "version_id": 9},
                          {"job_name": "reconciliation", "status": "succeeded", "version_id": 8}])
        entries = [entry.get("fields", {}) for entry in map(json.loads, self.server_log.read_text().splitlines())]
        opened = {event["backend_ref"] for event in entries if event.get("message") == "FILE relay TCP connection opened"}
        sessions = {event["session"] for event in entries if event.get("message") == "FILE relay TCP connection opened"
                    and event["backend_ref"] == "warehouse_platdev"}
        assert sessions, opened
        request_bytes = sum(event["bytes"] for event in entries
                            if event.get("message") == "FILE relay first TCP payload delivered"
                            and event.get("direction") == "up" and event.get("session") in sessions)
        response_bytes = sum(event["bytes"] for event in entries
                             if event.get("message") == "FILE relay first TCP payload written"
                             and event.get("direction") == "down" and event.get("session") in sessions)
        assert request_bytes > 0 and response_bytes > 0, (request_bytes, response_bytes)
        queues = {file: (self.mailbox / file).stat().st_size for file in ("app.log", "app.out")}
        assert all(queues.values()), queues
        encryption, request, reply = self.step(
            "Decrypt the native TCP opening and acknowledgment with the console and reject a different PSK",
            FileRelayEvidence.verify, self.binary, self.relay_config, self.mailbox, self.relay_environment,
            context.evidence, "relay/tcp/open", "warehouse_platdev",
        )
        assert request["id"] == request["params"]["session"] and request["id"] in sessions, request
        assert reply["result"] == {}, reply
        ddl = Mcp.call(endpoint, "clickhouse_native_select_columns_platdev", {"table_name": self.table})
        assert [column["name"] for column in ddl] == columns, ddl
        self.step("Decode the encrypted binary mailbox and follow a live record", self.verify_queue)
        (context.evidence / "native-file-relay.json").write_text(json.dumps({
            "outcome": "PASS", "tunnel": "FILE + PSK", "routing": "dynamic", "rowCount": len(rows), "columns": columns, "rows": rows,
            "opened_backends": sorted(opened), "mailbox_control_bytes": queues,
            "first_tcp_payload_bytes": {"request": request_bytes, "response": response_bytes},
            "encryption": encryption,
        }, indent=2))

    def verify_queue(self):
        command = [self.binary, "-c", self.relay_config, "console", "relay", "-f", self.relay_config.with_suffix(".vms.json")]
        requests = self.mailbox / "app.log"
        with subprocess.Popen([*command, "--tail", "1", requests], cwd=self.release.work,
                              env=self.relay_environment, stdout=subprocess.PIPE, bufsize=0) as follower:
            try:
                assert select([follower.stdout], [], [], 20)[0], "relay console did not print its initial record"
                assert json.loads(follower.stdout.readline())["method"] == "relay/tcp/open"
                rows = Mcp.call(self.endpoint, "clickhouse_native_select_top_platsit",
                                {"table_name": self.table, "limit": 1})
                assert rows[0]["job_name"] == "settlement", rows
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
            if hasattr(self, "broker_workload") and self.steps and not self.steps[-1]["passed"]:
                with suppress(subprocess.CalledProcessError, subprocess.TimeoutExpired):
                    logs = self.release.cmd("logs", f"deployment/{self.broker_workload}",
                                            "--all-containers", "--prefix", "--tail=100", timeout=15)
                    (self.context.evidence / "native-file-brokers.log").write_text(logs)
        finally:
            super().close()
