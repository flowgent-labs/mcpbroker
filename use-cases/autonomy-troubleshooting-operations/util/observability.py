"""Namespaced observability infrastructure for the Kubernetes scenarios."""

import json
import os
import subprocess
from time import monotonic, sleep

from util.release import ScenarioRelease


class ObservabilityStack:
    def __init__(self, context):
        self.context = context
        self.release = ScenarioRelease(context.root, context.timeout)

    def deploy_dashboard(self, dashboard_path):
        self.release.upload_image("grafana/grafana:12.1.1")
        self.release.helm("upgrade", "--install", "grafana", str(self.context.root / "deploy/grafana/helm"),
                          "--wait", "--timeout", "150s", "--set-file", f"dashboard={dashboard_path}")
        self.grafana = self.release.start_forward("service/grafana", 3000, health="/api/health")

    def deploy(self):
        context = self.context
        image = os.getenv("MCP_BROKER_E2E_IMAGE", "mcpbroker:local")
        repository, tag = image.rsplit(":", 1)
        self.release.open()
        for required in (image, "prom/prometheus:v3.5.0"):
            self.release.upload_image(required)
        broker = context.root.parents[1] / "deploy/helm/mcpbroker"
        self.release.helm("upgrade", "--install", "broker", str(broker), "--wait", "--timeout", "150s",
                          "--set", f"mcpbroker.image.repository={repository}",
                          "--set-string", f"mcpbroker.image.tag={tag}",
                          "--set", "mcpbroker.image.pullPolicy=Never",
                          "--set", "gateway.enabled=false",
                          "--set", "mcpbroker.config.broker.allowed_upstream_hosts[0]=mcpbroker-relay-bridge",
                          "--set", "mcpbroker.config.broker.deploy.startup_timeout_seconds=150",
                          "--set", "mcpbroker.config.broker.controller.request_timeout_seconds=170",
                          "--set", "mcpbroker.config.mgmt.enabled=true")
        self.deploy_relay(image)
        self.release.helm("upgrade", "--install", "prometheus", str(context.root / "deploy/prometheus/helm"),
                          "--wait", "--timeout", "150s")
        self.prometheus = self.release.start_forward("service/prometheus", 9090, health="/-/ready")

    def deploy_relay(self, image):
        name = "mcpbroker-relay"
        labels = {"app.kubernetes.io/name": "mcpbroker", "app.kubernetes.io/component": "relay"}
        config = {}
        containers = []
        for role, port in (("bridge", 9090), ("server", 9091)):
            relayer = {"transport": {"type": "file", "file": {"poll_interval": "25ms",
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
             "spec": {"selector": labels, "ports": [{"name": "mcp", "port": 8080, "targetPort": "mcp"}]}})
        self.release.cmd("rollout", "status", "deployment/" + name, "--timeout=120s")

    def wait_for_virtual_server(self, name):
        status = {}
        deadline = monotonic() + 165
        while monotonic() < deadline:
            try:
                resource = self.release.cmd("get", "virtualmcpserver", name, "-o", "json", timeout=10)
                status = json.loads(resource).get("status", {})
                if any(condition["type"] == "Ready" and condition["status"] == "True"
                       for condition in status.get("conditions", [])):
                    return
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                pass
            sleep(1)
        raise TimeoutError(f"{name} was not reconciled: {status}")

    def register(self, resource):
        name = resource["metadata"]["name"]
        self.release.apply(resource)
        self.wait_for_virtual_server(name)
        return self.release.start_forward("service/mcpbroker-" + name, 8081) + "/mcp"

    def close(self):
        self.release.close()
