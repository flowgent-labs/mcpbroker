"""Query real ClickHouse from an egress-isolated Broker over a VM/host FILE mailbox."""

import json
import os
from pathlib import Path
from secrets import token_hex
from uuid import uuid4

from verifier.context import BaseVerifier, E2EImagesDefinitions, Mcp
from util.host import Host
from util.kubernetes import ScenarioRelease


class E2ES37FileRelayClickHouseVerifier(BaseVerifier):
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
CREATE DATABASE relay_fixture;
CREATE TABLE relay_fixture.job_runs (version_id UInt64, status String, run_id String)
    ENGINE = MergeTree ORDER BY version_id;
INSERT INTO relay_fixture.job_runs VALUES (1, 'succeeded', '{self.run_id}'), (2, 'failed', '{self.run_id}');
CREATE USER report_reader IDENTIFIED WITH sha256_password BY 'fixture-reader' SETTINGS readonly = 1;
GRANT SELECT ON relay_fixture.job_runs TO report_reader;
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
        upstream = self.release.start_forward(
            "service/clickhouse-mcp", 8000, health="/health", local_port=self.upstream_port,
        ) + "/mcp"
        self.mailbox = self.release.work / "mailbox"
        self.mailbox.mkdir(mode=0o700)
        psk = token_hex(32)
        vm_mailbox = {"mbox_vm_path": "/workspace/mailbox", "poll_interval": "25ms",
                      "mode": "PSK", "psk_secret_ref": "relay-file-psk"}
        server = self.release.work / "server.json"
        server_port = Host.available_port()
        server.write_text(json.dumps({
            "mgmt": {"enabled": True, "host": "127.0.0.1", "port": server_port},
            "relayer": {
                "transport": {"type": "FILE", "file": {**vm_mailbox, "mbox_host_path": str(self.mailbox)}},
                "backends": {"warehouse": {"kind": "api", "endpoint": upstream}},
            },
        }))
        binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        env = {name: value for name, value in os.environ.items()
               if not name.startswith("MCPBROKER__") and name != "MCP_RELAY_QUEUE_KEY"}
        env["relay-file-psk"] = psk
        log = self.release.stack.enter_context((context.evidence / "file-relay-server.log").open("w"))
        self.release.stack.enter_context(Host.service(
            [binary, "-c", server, "relay", "--server"], server_port, env=env, cwd=self.release.work, log=log,
        ))
        self._deploy_broker(vm_mailbox, psk)
        self.endpoint = self.release.start_forward("deployment/file-relay-broker", 8080) + "/mcp"

    def _deploy_broker(self, vm_mailbox, psk):
        name = "file-relay-broker"
        labels = {"app": name}
        config = {
            "broker.json": {"server": {"broker": {"bind": "0.0.0.0:8080"}}},
            "bridge.json": {"relayer": {
                "transport": {"type": "FILE", "file": vm_mailbox},
                "bridge": {"listen": "0.0.0.0:8081", "timeout": "20s"},
            }},
            "manifest.json": {
                "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer", "metadata": {"name": name},
                "spec": {
                    "secretRef": "file-relay-credentials",
                    "backends": [
                        {"name": "bridge", "kind": "relay",
                         "tunnel": {"type": "FILE", "endpoint": "file:///workspace/mailbox"},
                         "tls": {"mode": "PSK", "pskSecretEnv": "RELAY_PSK"}},
                        {"name": "warehouse", "kind": "api", "api": {"endpoint": "http://clickhouse-mcp.invalid/mcp"},
                         "tunnelRef": "bridge"},
                    ],
                    "virtualTools": [{"name": "read_failed_jobs", "pipeline": [
                        {"id": "query", "kind": "jq", "spec": {"from": "$input", "expr": json.dumps(
                            "SELECT version_id, status, run_id FROM relay_fixture.job_runs "
                            "WHERE status = 'failed' ORDER BY version_id DESC LIMIT 100"
                        )}},
                        {"id": "result", "kind": "call", "spec": {
                            "backendRef": "warehouse", "tool": "run_query", "vars": {"query": "$query"}, "timeout": "25s",
                        }},
                        {"id": "done", "kind": "return", "spec": {"from": "$result"}},
                    ]}],
                },
            },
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
             "stringData": {"credentials.env": f"RELAY_PSK={psk}\n"}},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": name},
             "spec": {"podSelector": {"matchLabels": labels}, "policyTypes": ["Egress"]}},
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

    def execute(self, context):
        queues = [self.mailbox / filename for filename in ("app.log", "app.out")]
        before = [path.stat().st_size if path.exists() else 0 for path in queues]
        response = Mcp.call(self.endpoint, "read_failed_jobs")
        assert not response.get("isError"), response
        result = json.loads(response["content"][0]["text"])
        assert result == {"columns": ["version_id", "status", "run_id"],
                          "rows": [[2, "failed", self.run_id]]}, result
        after = [path.stat().st_size for path in queues]
        assert all(end > start for start, end in zip(before, after)), (before, after)
        (context.evidence / "file-relay-query.json").write_text(json.dumps({
            "result": result, "mailbox_bytes_before": before, "mailbox_bytes_after": after,
        }, indent=2))

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
