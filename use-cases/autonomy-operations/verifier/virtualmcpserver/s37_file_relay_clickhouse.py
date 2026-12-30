"""Query ClickHouse through its HTTPS MCP API over a shared FILE mailbox."""

from copy import deepcopy
import json
import os
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from secrets import token_hex
from threading import Thread
from uuid import uuid4

import yaml

from util.file_relay_evidence import FileRelayEvidence
from util.host import Host
from util.kubernetes import ScenarioRelease
from util.opencode_fixture import OpenCodeFixture
from util.tls_fixture import TlsFixture
from verifier.context import BaseVerifier, E2EImagesDefinitions, Mcp


class ClickHouseHttpsFixture(BaseHTTPRequestHandler):
    def forward(self):
        size = int(self.headers.get("Content-Length", 0))
        headers = {name: self.headers[name] for name in (
            "Accept", "Content-Type", "Mcp-Session-Id", "MCP-Protocol-Version",
        ) if name in self.headers}
        request_body = self.rfile.read(size)
        peer = HTTPConnection("127.0.0.1", self.server.upstream_port, timeout=20)
        try:
            peer.request(self.command, self.path, request_body, headers)
            reply = peer.getresponse()
            payload = reply.read()
            self.server.tls_requests.append({"method": self.command, "path": self.path, "tls": self.connection.version(),
                                            "requestBody": request_body.decode(errors="replace"),
                                            "response": {"status": reply.status, "contentType": reply.getheader("Content-Type"),
                                                         "body": payload.decode(errors="replace")}})
            self.send_response(reply.status)
            for key in ("Content-Type", "Mcp-Session-Id", "MCP-Protocol-Version"):
                if value := reply.getheader(key):
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        finally:
            peer.close()

    do_POST = forward
    do_DELETE = forward


class E2ES37FileRelayClickHouseVerifier(BaseVerifier):
    database = "e2e_autonomy_operations_clickhouse_api_dev"
    table = "e2e_autonomy_operations_clickhouse_api_job_runs"

    def deploy(self, context):
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.namespace = f"mcpbroker-file-ch-{uuid4().hex[:8]}"
        self.release.open()
        self.broker_image = E2EImagesDefinitions.reference("mcpbroker")
        clickhouse_image = E2EImagesDefinitions.reference("clickhouse-native")
        mcp_image = E2EImagesDefinitions.reference("clickhouse-mcp")
        for image in (clickhouse_image, mcp_image, self.broker_image):
            self.release.upload_image(image)
        self.run_id = token_hex(12)
        sql = self.release.work / "init.sql"
        sql.write_text(f"""
CREATE DATABASE {self.database};
CREATE TABLE {self.database}.{self.table} (version_id UInt64, status String, job_name String)
    ENGINE = MergeTree ORDER BY version_id;
INSERT INTO {self.database}.{self.table} VALUES
    (1, 'succeeded', 'settlement-{self.run_id}'), (2, 'failed', 'retry-{self.run_id}'),
    (3, 'succeeded', 'reconciliation-{self.run_id}');
CREATE USER report_reader IDENTIFIED WITH sha256_password BY 'fixture-reader' SETTINGS readonly = 1;
GRANT SELECT ON {self.database}.{self.table} TO report_reader;
""")
        charts = context.root / "deploy"
        self.release.helm("upgrade", "--install", "clickhouse-server", str(charts / "clickhouse-server/helm"),
                          "--set-string", f"image={clickhouse_image}", "--set-file", f"initSql={sql}",
                          "--wait", "--timeout", "240s")
        self.upstream_port = Host.available_port()
        self.release.helm("upgrade", "--install", "clickhouse-mcp", str(charts / "clickhouse-mcp/helm"),
                          "--set-string", f"image={mcp_image}",
                          "--set-string", f"env.CLICKHOUSE_MCP_ALLOWED_HOSTS=127.0.0.1:{self.upstream_port}",
                          "--wait", "--timeout", "240s")

    def init(self, context):
        self.release.start_forward(
            "service/clickhouse-mcp", 8000, health="/health", local_port=self.upstream_port,
        )
        ca, tls, _, _ = TlsFixture.create(self.release.work, client_auth=False)
        https = self.release.stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), ClickHouseHttpsFixture))
        https.upstream_port = self.upstream_port
        https.tls_requests = self.tls_requests = []
        https.socket = tls.wrap_socket(https.socket, server_side=True)
        Thread(target=https.serve_forever, daemon=True).start()
        self.release.stack.callback(https.shutdown)
        self.upstream = f"https://127.0.0.1:{https.server_port}/mcp"
        sample = (context.root.parents[1] / ".agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver"
                  / "clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml")
        self.manifest = yaml.safe_load(sample.read_text())
        relay, tls = FileRelayEvidence.require_psk(self.manifest)
        self.broker_psk_env = tls["pskSecretEnv"]
        for tool in self.manifest["spec"]["virtualTools"]:
            environment = tool["name"].rsplit("_plat", 1)[-1]
            database = f"e2e_autonomy_operations_clickhouse_api_{environment}"
            database_input = tool["inputSchema"]["properties"]["database"]
            database_input.update(enum=[database], default=database)
        targets = [{"name": backend["name"], "kind": "api", "endpoint": self.upstream, "tls": {"ca_cert": ca.read_text()}}
                   for backend in self.manifest["spec"]["backends"]["static_services"] if backend["kind"] == "api"]
        self.dynamic_endpoint = f"http://127.0.0.1:{self.upstream_port}/mcp"
        self.manifest["spec"]["backends"]["static_services"].append({
            "name": "clickhouse-dynamic", "kind": "api", "api": {"endpoint": self.dynamic_endpoint},
            "tunnelRef": relay["name"],
        })
        tools = self.manifest["spec"]["virtualTools"]
        dynamic = deepcopy(next(tool for tool in tools if tool["name"] == "clickhouse_select_top_platdev"))
        dynamic["name"] = "clickhouse_select_dynamic_fixture"
        call, = (step for step in dynamic["pipeline"] if step["kind"] == "call")
        call["spec"]["backendRef"] = "clickhouse-dynamic"
        tools.append(dynamic)
        self.manifest["spec"]["secretRef"] = "file-relay-credentials"
        relay["tunnel"]["endpoint"] = "file:///workspace/mailbox"
        self.mailbox = self.release.work / "mailbox"
        self.mailbox.mkdir(mode=0o700)
        psk = token_hex(32)
        vm_mailbox = {"mbox_vm_path": "/workspace/mailbox", "poll_interval": "25ms",
                      "mode": "PSK", "psk_secret_ref": "relay-file-psk"}
        server = self.relay_config = self.release.work / "server.json"
        server_port = Host.available_port()
        server.write_text(json.dumps({
            "mgmt": {"enabled": True, "host": "127.0.0.1", "port": server_port},
            "relayer": {
                "transport": {"type": "FILE", "file": {**vm_mailbox, "mbox_host_path": str(self.mailbox)}},
                "backends": {"allow_dynamic_service_routing": True, "static_services": targets},
            },
        }))
        binary = self.binary = Path(os.getenv(
            "MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker"
        )).resolve(strict=True)
        env = self.relay_environment = {name: value for name, value in os.environ.items()
                                        if not name.startswith("MCPBROKER__") and name != "MCP_RELAY_QUEUE_KEY"}
        env["relay-file-psk"] = psk
        log = self.release.stack.enter_context((context.evidence / "file-relay-server.log").open("w"))
        self.release.stack.enter_context(Host.service(
            [binary, "-c", server, "relay", "--server"], server_port, env=env, cwd=self.release.work, log=log,
        ))
        self._deploy_broker(vm_mailbox, psk)

    def _deploy_broker(self, vm_mailbox, psk):
        name = "file-relay-broker"
        labels = {"app": name}
        config = {
            "broker.json": {"server": {"broker": {"bind": "0.0.0.0:8080"}}},
            "bridge.json": {"relayer": {
                "transport": {"type": "FILE", "file": vm_mailbox},
                "bridge": {"listen": "0.0.0.0:8081", "timeout": "20s"},
            }},
            "manifest.json": self.manifest,
        }
        containers = []
        for role, port, args in (
            ("broker", 8080, ["broker", "--manifest", "/etc/fixture/manifest.json"]),
            ("bridge", 8081, ["relay", "--bridge"]),
        ):
            mounts = [{"name": "config", "mountPath": "/etc/fixture", "readOnly": True},
                      {"name": "mailbox", "mountPath": "/workspace/mailbox", "readOnly": role == "broker"}]
            if role == "bridge":
                mounts.append({"name": "relay-psk", "mountPath": "/var/run/secrets/mcpbroker/relay-file-psk",
                               "readOnly": True})
            else:
                mounts.append({"name": "credentials", "mountPath": "/run/secrets/mcpbroker/broker/file-relay-credentials.env",
                               "subPath": "credentials.env", "readOnly": True})
            containers.append({
                "name": role, "image": self.broker_image, "imagePullPolicy": "Never",
                "args": ["-c", f"/etc/fixture/{role}.json", *args], "volumeMounts": mounts,
                "readinessProbe": {"httpGet": {"path": "/healthz", "port": port}, "periodSeconds": 1},
            })
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name},
             "data": {key: json.dumps(value) for key, value in config.items()}},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "relay-file-psk"},
             "stringData": {"key": psk}},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "file-relay-credentials"},
             "stringData": {"credentials.env": f"{self.broker_psk_env}={psk}\n"}},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": name},
             "spec": {"podSelector": {"matchLabels": labels}, "policyTypes": ["Egress"]}},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name},
             "spec": {"selector": labels, "ports": [{"port": 8080}]}},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                 "automountServiceAccountToken": False,
                 "securityContext": {"runAsUser": os.getuid(), "runAsGroup": os.getgid()},
                 "containers": containers,
                 "volumes": [{"name": "config", "configMap": {"name": name}},
                             {"name": "relay-psk", "secret": {"secretName": "relay-file-psk"}},
                             {"name": "credentials", "secret": {"secretName": "file-relay-credentials",
                                 "items": [{"key": "credentials.env", "path": "credentials.env"}]}},
                             {"name": "mailbox", "hostPath": {"path": str(self.mailbox), "type": "Directory"}}],
             }}}},
        )
        self.release.cmd("rollout", "status", f"deployment/{name}", "--timeout=240s", timeout=245)

    result_columns = ["version_id", "status", "job_name"]

    def decode_rows(self, response):
        result = json.loads(response["result"])
        assert result["columns"] == self.result_columns, result
        return result["rows"]

    def verify_database_query(self):
        audit = f"""
SYSTEM FLUSH LOGS;
SELECT initial_user, interface, query, result_rows
FROM system.query_log
WHERE type = 'QueryFinish' AND initial_user = 'report_reader'
  AND has(tables, '{self.database}.{self.table}')
ORDER BY event_time_microseconds DESC LIMIT 1
FORMAT JSONEachRow;
"""
        logged = self.release.cmd(
            "exec", "-i", "deployment/clickhouse-server", "--", "sh", "-ec",
            'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD" --multiquery',
            payload=audit,
        )
        entry = json.loads(logged)
        assert entry["interface"] == 2 and int(entry["result_rows"]) == 2, entry
        assert "SELECT" in entry["query"] and self.table in entry["query"], entry
        return {"port": 8123, **entry}

    def execute(self, context):
        queues = [self.mailbox / filename for filename in ("app.log", "app.out")]
        before = [path.stat().st_size if path.exists() else 0 for path in queues]
        columns = self.result_columns
        rows = self.step("Query ClickHouse over FILE from OpenCode and verify both rows", OpenCodeFixture.query,
                         context, self.release, "http://file-relay-broker:8080/mcp", "e2e-clickhouse-api-query-file-relay",
                         columns, [[3, "succeeded", f"reconciliation-{self.run_id}"],
                                   [1, "succeeded", f"settlement-{self.run_id}"]], decode=self.decode_rows)
        assert any(item["method"] == "POST" and item["tls"] for item in self.tls_requests), self.tls_requests
        after = [path.stat().st_size for path in queues]
        assert all(end > start for start, end in zip(before, after)), (before, after)
        database_query = self.step("Verify the real ClickHouse HTTP port executed the query", self.verify_database_query)
        encryption, request, reply = self.step(
            "Decrypt the ClickHouse query and response with the console and reject a different PSK",
            FileRelayEvidence.verify, self.binary, self.relay_config, self.mailbox, self.relay_environment,
            context.evidence, "tools/call", "clickhouse-mcp_platdev__run_query",
        )
        assert self.table in request["params"]["arguments"]["query"], request
        assert self.decode_rows(reply["result"]["structuredContent"]) == rows, reply
        self.step("Route a FILE API request to its endpoint without a static service", self.verify_dynamic, context, rows)
        (context.evidence / "clickhouse-upstream-http.jsonl").write_text(
            "".join(json.dumps(packet) + "\n" for packet in self.tls_requests)
        )
        (context.evidence / "file-relay-query.json").write_text(json.dumps({
            "outcome": "PASS", "tunnel": "FILE + PSK", "rowCount": len(rows), "columns": columns, "rows": rows,
            "upstream": self.upstream, "tls_requests": [{key: packet[key] for key in ("method", "path", "tls")}
                                                        for packet in self.tls_requests], "databaseQuery": database_query,
            "mailbox_bytes_before": before, "mailbox_bytes_after": after, "encryption": encryption,
        }, indent=2))

    def verify_dynamic(self, context, expected_rows):
        endpoint = self.release.start_forward("deployment/file-relay-broker", 8080) + "/mcp"
        rows = Mcp.call(endpoint, "clickhouse_select_dynamic_fixture", {
            "database": self.database, "table_name": self.table, "limit": 3, "columns": self.result_columns,
            "order_columns": ["version_id"], "order_direction": "desc", "filter": {"status": "succeeded"},
        })
        assert self.decode_rows(rows) == expected_rows, rows
        captured = FileRelayEvidence.capture(
            self.binary, self.relay_config, self.mailbox, self.relay_environment, context.evidence,
        )
        request, = (event for event in captured["requests"]
                    if event.get("method") == "tools/call"
                    and event["params"]["name"] == "clickhouse-dynamic__run_query")
        assert request["_mcpbrokerEndpoint"] == self.dynamic_endpoint, request
        reply, = (event for event in captured["responses"] if event.get("id") == request["id"])
        assert self.decode_rows(reply["result"]["structuredContent"]) == expected_rows, reply
        (context.evidence / "file-relay-dynamic-route.json").write_text(json.dumps({
            "endpoint": self.dynamic_endpoint, "requestId": request["id"], "rowCount": len(expected_rows),
        }, indent=2))

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
