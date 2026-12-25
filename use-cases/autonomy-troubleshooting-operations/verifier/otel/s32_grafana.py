"""Exercise two registered brokers and verify the Grafana overview."""

from concurrent.futures import ThreadPoolExecutor
import json
from time import monotonic, time

from util.verify import call, rpc
from util.context import BaseVerifier
from util.observability import ObservabilityStack
from util.structured_logs import StructuredLogs
from util.prometheus import Prometheus
from util.grafana import GrafanaOverview


class E2ES32GrafanaDashboardVerifier(BaseVerifier):
    traffic = {"metrics-settlement": (3, 1), "metrics-audit": (1, 1)}

    def deploy(self, context):
        self.stack = ObservabilityStack(context)
        self.dashboard_path = context.root.parents[1] / "deploy/apm/grafana/mcpbroker-overview.json"
        self.stack.deploy()
        self.stack.deploy_dashboard(self.dashboard_path)
        self.prometheus = Prometheus(self.stack.prometheus)

    def init(self, context):
        self.endpoints = {name: self.stack.register(self.manifest(name)) for name in self.traffic}
        self.prometheus.wait_for_targets(self.traffic.keys())

    @staticmethod
    def manifest(name):
        return {
            "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer", "metadata": {"name": name},
            "spec": {"deployment": "k8s_envoy", "backends": {
                "relay": {"kind": "relay", "endpoint": "http://mcpbroker-relay-bridge:8080/"},
                "latency-probe": {"kind": "command", "endpoint": "relay"},
            }, "virtualTools": [{"name": "probe", "pipeline": [
                {"id": "result", "kind": "command", "spec": {
                    "backend": "latency-probe", "command": "sleep", "args": ["0.4"]}},
                {"id": "done", "kind": "return", "spec": {"from": "$result", "expr": ".exit_code"}},
            ]}]},
        }

    def execute(self, context):
        self.step("Generate successful and failed tool calls through the live Relay", self.generate_traffic)
        self.step("Verify Prometheus counted each successful and failed call", self.prometheus.require_tool_counts,
                  self.expected_calls)
        sample_end = int(time() * 1000)
        self.step("Verify structured startup logs from the monitored workloads", self.verify_logs)
        ratios = {name: good / (good + bad) for name, (good, bad) in self.traffic.items()}
        overview = GrafanaOverview(self.stack.grafana, json.loads(self.dashboard_path.read_text()), ratios)
        self.step("Validate every overview curve in Grafana with Python Playwright", overview.verify,
                  sample_end, context.root / "reports/s32-grafana-overview.png")

    def generate_traffic(self):
        with ThreadPoolExecutor(max_workers=len(self.endpoints)) as executor:
            jobs = {name: executor.submit(self.call_mix, self.endpoints[name], *mix)
                    for name, mix in self.traffic.items()}
            self.expected_calls = {
                (name, outcome): count
                for name, job in jobs.items()
                for outcome, count in zip(("success", "error"), job.result())
            }

    @staticmethod
    def call_mix(endpoint, good, bad):
        deadline = monotonic() + 22
        batches = 0
        while monotonic() < deadline:
            for _ in range(good):
                assert call(endpoint, "probe") == 0
            for _ in range(bad):
                response = rpc(endpoint, "tools/call", {"name": "absent-tool"})
                assert "error" in response or response["result"].get("isError"), response
            batches += 1
        return batches * good, batches * bad

    def verify_logs(self):
        events = {
            "broker-mcpbroker-api": ("mcpbroker-api", "control plane listening"),
            "broker-mcpbroker-controller": ("controller", "watching VirtualMCPServer resources"),
            "mcpbroker-relay": ("relay-server", "relay server started"),
            **{f"mcpbroker-{name}": ("broker", "virtual MCP server listening") for name in self.traffic},
        }
        for deployment, (container, event) in events.items():
            output = self.stack.release.cmd("logs", f"deployment/{deployment}", "-c", container, "--tail=100", timeout=15)
            StructuredLogs.require_event(output, deployment, event)

    def close(self):
        if hasattr(self, "stack"):
            self.stack.close()
