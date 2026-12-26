"""Exercise two registered brokers and verify the Grafana overview."""

from concurrent.futures import ThreadPoolExecutor
import json
import os
from time import monotonic, time

from util.context import BaseVerifier, Mcp
from util.grafana import GrafanaOverview
from util.kubernetes import ScenarioRelease
from util.logging import StructuredLogs
from util.prometheus import Prometheus


class E2ES32GrafanaDashboardVerifier(BaseVerifier):
    traffic = {"metrics-settlement": (3, 1), "metrics-audit": (1, 1)}

    def deploy(self, context):
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.open(self.release.relay_namespace)
        self.relay = self.release.workload("relay")
        self.bridge_host = self.release.hostname(self.relay + "-bridge", self.release.relay_namespace)
        image = os.getenv("MCP_BROKER_E2E_IMAGE", "mcpbroker:local")
        self.release.upload_image(image)
        repository, tag = image.rsplit(":", 1)
        broker = context.root.parents[1] / "deploy/helm/mcpbroker"
        self.release.helm("upgrade", "--install", self.release.prefix, str(broker), "--timeout", "150s",
                          "--set", "fullnameOverride=" + self.release.prefix,
                          "--set", f"mcpbroker.image.repository={repository}",
                          "--set-string", f"mcpbroker.image.tag={tag}",
                          "--set", "mcpbroker.image.pullPolicy=Never",
                          "--set", "gateway.enabled=false",
                          "--set", "mcpbroker.config.broker.allowed_upstream_hosts[0]=" + self.bridge_host,
                          "--set", "mcpbroker.config.broker.deploy.kubernetes_workload_prefix=" + self.release.prefix,
                          "--set", "mcpbroker.config.broker.deploy.startup_timeout_seconds=150",
                          "--set", "mcpbroker.config.broker.controller.request_timeout_seconds=170",
                          "--set", "mcpbroker.config.mgmt.enabled=true")
        for role in ("api", "controller"):
            self.release.cmd("rollout", "status", "deployment/" + self.release.workload(role), "--timeout=240s")
        self.deploy_relay(image)
        self.prometheus = Prometheus.deploy(self.release)
        self.dashboard_path = context.root.parents[1] / "deploy/apm/grafana/mcpbroker-overview.json"
        self.grafana = GrafanaOverview.deploy(self.release, self.dashboard_path)

    def deploy_relay(self, image):
        name = self.relay
        labels = {"app.kubernetes.io/name": "mcpbroker", "app.kubernetes.io/component": "relay"}
        config = {}
        containers = []
        for role, port in (("bridge", 9090), ("server", 9091)):
            relayer = {"transport": {"type": "FILE", "file": {"poll_interval": "25ms",
                       "mbox_vm_path": "/workspace/.cache", "mbox_host_path": "/workspace/.cache"}}}
            port_name = "mgmt-" + role
            ports = [{"name": port_name, "containerPort": port}]
            if role == "bridge":
                relayer["bridge"] = {"listen": "0.0.0.0:8080", "timeout": "8s"}
                ports.append({"name": "mcp", "containerPort": 8080})
            else:
                relayer["backends"] = {"latency-probe": {"kind": "command",
                    "rules": {"sleep": {"program": "/bin/sleep", "argv": [["0.4"]]}}}}
            config[role + ".yaml"] = json.dumps({
                "mgmt": {"enabled": True, "host": "0.0.0.0", "port": port},
                "logging": {"mode": "JSON"},
                "relayer": relayer,
            })
            containers.append({
                "name": "relay-" + role, "image": image, "imagePullPolicy": "Never",
                "args": ["-c", f"/etc/mcpbroker/{role}.yaml", "relay", "--" + role],
                "ports": ports,
                "readinessProbe": {"httpGet": {"path": "/readyz", "port": port_name}, "timeoutSeconds": 5},
                "volumeMounts": [{"name": "workspace", "mountPath": "/workspace"},
                                 {"name": "config", "mountPath": "/etc/mcpbroker", "readOnly": True}],
            })
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name}, "data": config},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                 "automountServiceAccountToken": False,
                 "securityContext": {"runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532},
                 "containers": containers,
                 "volumes": [{"name": "workspace", "emptyDir": {}},
                             {"name": "config", "configMap": {"name": name}}]}}}},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name + "-bridge"},
             "spec": {"selector": labels, "ports": [{"name": "mcp", "port": 8080, "targetPort": "mcp"}]}},
            namespace=self.release.relay_namespace)
        self.release.cmd("rollout", "status", "deployment/" + name, "--timeout=120s", namespace=self.release.relay_namespace)

    def init(self, context):
        self.endpoints = {name: self.release.register(self.manifest(name)) for name in self.traffic}
        self.prometheus.wait_for_targets(self.traffic.keys())

    def manifest(self, name):
        return {
            "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer", "metadata": {"name": name},
            "spec": {"deployment": "k8s_envoy", "backends": {
                "relay-bridge": {"kind": "relay", "endpoint": f"http://{self.bridge_host}:8080/", "relay_protocol": "FILE"},
                "latency-probe": {"kind": "command", "transport": "relay-bridge"},
            }, "virtualTools": [{"name": "probe", "pipeline": [
                {"id": "result", "kind": "command", "spec": {
                    "backend": "latency-probe", "command": "sleep", "args": ["0.4"]}},
                {"id": "done", "kind": "return", "spec": {"from": "$result", "expr": ".exit_code"}},
            ]}]},
        }

    def execute(self, context):
        self.step("Verify structured startup logs from the monitored workloads", self.verify_logs)
        self.step("Generate successful and failed tool calls through the live Relay", self.generate_traffic)
        self.step("Verify Prometheus counted each successful and failed call", self.prometheus.require_tool_counts,
                  self.expected_calls)
        sample_end = int(time() * 1000)
        ratios = {name: good / (good + bad) for name, (good, bad) in self.traffic.items()}
        overview = GrafanaOverview(self.grafana, json.loads(self.dashboard_path.read_text()), ratios)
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
                assert Mcp.call(endpoint, "probe") == 0
            for _ in range(bad):
                response = Mcp.rpc(endpoint, "tools/call", {"name": "absent-tool"})
                assert "error" in response or response["result"].get("isError"), response
            batches += 1
        return batches * good, batches * bad

    def verify_logs(self):
        events = {
            self.release.workload("api"): ("mcpbroker-api", "control plane listening"),
            self.release.workload("controller"): ("controller", "watching VirtualMCPServer resources"),
            self.relay: ("relay-server", "relay server started"),
            **{self.release.workload(name): ("broker", "virtual MCP server listening") for name in self.traffic},
        }
        for deployment, (container, event) in events.items():
            namespace = self.release.relay_namespace if deployment == self.relay else self.release.namespace
            output = self.release.cmd("logs", f"deployment/{deployment}", "-c", container, "--tail=100",
                                      timeout=15, namespace=namespace)
            StructuredLogs.require_event(output, deployment, event)

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
