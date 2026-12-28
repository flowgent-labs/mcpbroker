"""Exercise the ClickHouse native wire protocol through a feature-enabled Broker."""

import json
import os
from pathlib import Path
from secrets import token_hex
from uuid import uuid4

from util.context import BaseVerifier, Mcp
from util.host import Host
from util.kubernetes import Kubernetes, ScenarioRelease


class E2ES35NativeClickHouseVerifier(BaseVerifier):
    def deploy(self, context):
        if Kubernetes.context != "colima":
            raise ValueError("ClickHouse E2E requires the Colima default Kubernetes context")
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.namespace = f"mcpbroker-native-ch-{uuid4().hex[:8]}"
        self.release.open()
        self.password = token_hex(18)
        image = os.getenv("MCPBROKER_E2E_CLICKHOUSE_IMAGE",
                          "registry.cn-shenzhen.aliyuncs.com/wl4g/clickhouse_clickhouse-server:25.8.33.6")
        self.release.upload_image(image)
        labels = {"app": "clickhouse"}
        secret = {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "clickhouse"},
                  "stringData": {"CLICKHOUSE_PASSWORD": self.password}}
        container = {
            "name": "clickhouse", "image": image, "imagePullPolicy": "Never",
            "ports": [{"containerPort": 9000}],
            "env": [{"name": "CLICKHOUSE_USER", "value": "fixture_user"},
                    {"name": "CLICKHOUSE_DB", "value": "fixtures"}],
            "envFrom": [{"secretRef": {"name": "clickhouse"}}],
            "readinessProbe": {"tcpSocket": {"port": 9000}, "periodSeconds": 1},
            "resources": {"requests": {"cpu": "200m", "memory": "256Mi"},
                          "limits": {"cpu": "2", "memory": "2Gi"}},
        }
        workload = {
            "apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": "clickhouse"},
            "spec": {"replicas": 1, "selector": {"matchLabels": labels},
                     "template": {"metadata": {"labels": labels}, "spec": {"containers": [container]}}},
        }
        self.release.apply(secret, workload)
        self.release.cmd("rollout", "status", "deployment/clickhouse", "--timeout=120s", timeout=125)

    def init(self, context):
        self.release.cmd("exec", "-i", "deployment/clickhouse", "--", "sh", "-ec",
                         'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD" '
                         '--database "$CLICKHOUSE_DB" --multiquery', payload="""
CREATE TABLE events (customer_id UInt64, status String, internal_note String) ENGINE = Memory;
INSERT INTO events VALUES (1, 'active', 'internal'), (2, 'inactive', 'internal');
""")
        port = Host.available_port()
        self.release.stack.enter_context(Host.service(
            ["kubectl", "--context", Kubernetes.context, "-n", self.release.namespace,
             "port-forward", "deployment/clickhouse", f"{port}:9000"], port,
        ))
        config = self.release.work / "broker.json"
        broker_port = Host.available_port()
        config.write_text(json.dumps({"server": {"broker": {"bind": f"127.0.0.1:{broker_port}"}}}))
        manifest = self.release.work / "clickhouse.json"
        backends = [{
            "name": name, "kind": "database", "dialect": "clickhouse",
            "endpoint": f"tcp://127.0.0.1:{port}", "database": "fixtures",
            "max_connections": 2, "connect_timeout": "3s", "idle_timeout": "15s",
            "auth": {"mode": "password", "username": "fixture_user", "secretRef": reference},
        } for name, reference in (("warehouse", "CLICKHOUSE_FIXTURE_PASSWORD"), ("bad-login", "CLICKHOUSE_WRONG_PASSWORD"))]
        tools = [{
            "name": tool, "pipeline": [
                {"id": "rows", "kind": "sql", "spec": {
                    "backend_ref": backend, "sql_acl_ref": "readonly", "query": query,
                    "allowed_tables": ["fixtures.events"], "denied_columns": ["internal_note"],
                    "timeout": "8s",
                }},
                {"id": "done", "kind": "return", "spec": {"from": "$rows"}},
            ],
        } for tool, backend, query in (
            ("native_rows", "warehouse", "SELECT customer_id, status FROM fixtures.events ORDER BY customer_id"),
            ("denied_column", "warehouse", "SELECT internal_note FROM fixtures.events"),
            ("bad_login", "bad-login", "SELECT customer_id FROM fixtures.events"),
        )]
        manifest.write_text(json.dumps({
            "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer", "metadata": {"name": "native-clickhouse"},
            "spec": {"backends": backends, "sql_acls": [{"name": "readonly", "expr": "sql.verb == 'select'"}],
                     "virtualTools": tools},
        }))
        wrong_password = token_hex(18)
        env = {**os.environ, "CLICKHOUSE_FIXTURE_PASSWORD": self.password, "CLICKHOUSE_WRONG_PASSWORD": wrong_password}
        log = self.release.stack.enter_context((self.release.work / "broker.log").open("w+"))
        try:
            self.release.stack.enter_context(Host.service(
                [self.binary, "-c", config, "broker", "--manifest", manifest],
                broker_port, env=env, cwd=self.release.work, log=log,
            ))
        except (AssertionError, TimeoutError) as error:
            log.seek(0)
            raise RuntimeError(f"ClickHouse broker did not start: {log.read()}") from error
        self.endpoint = f"http://127.0.0.1:{broker_port}/mcp"
        self.wrong_password = wrong_password

    def execute(self, context):
        result = Mcp.call(self.endpoint, "native_rows")
        assert result == {"rows": [{"customer_id": 1, "status": "active"},
                                   {"customer_id": 2, "status": "inactive"}], "rowCount": 2}, result
        result = Mcp.rpc(self.endpoint, "tools/call", {"name": "denied_column"})["result"]
        assert result["isError"] and "SQL ACL denied" in result["content"][0]["text"], result
        result = Mcp.rpc(self.endpoint, "tools/call", {"name": "bad_login"})["result"]
        assert result["isError"], result
        assert result["structuredContent"]["error"]["code"] == "database_authentication_failed", result
        assert self.wrong_password not in json.dumps(result)

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
