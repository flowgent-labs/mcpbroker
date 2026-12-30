"""Deploy the restricted FILE Relay used by observability verifiers."""

import json
from secrets import token_hex


class FileRelay:
    workload_secret_name = "relay-workload-credentials"

    @staticmethod
    def deploy(release, name, image, heartbeat_api=None):
        labels = {"app.kubernetes.io/name": "mcpbroker", "app.kubernetes.io/component": "relay"}
        config = {}
        containers = []
        for role, port in (("bridge", 9090), ("server", 9091)):
            relayer = {"transport": {"type": "FILE", "file": {"poll_interval": "25ms",
                       "mbox_vm_path": "/workspace/.cache", "mbox_host_path": "/workspace/.cache",
                       "mode": "PSK", "psk_secret_ref": "relay-file-psk"}}}
            port_name = "mgmt-" + role
            ports = [{"name": port_name, "containerPort": port}]
            if role == "bridge":
                relayer["bridge"] = {"listen": "0.0.0.0:8080", "timeout": "8s"}
                ports.append({"name": "mcp", "containerPort": 8080})
            else:
                relayer["backends"] = {"static_services": [{
                    "name": "latency-probe",
                    "kind": "command",
                    "rules": {"sleep": {"program": "/bin/sleep", "argv": [["0.4"]]}},
                }]}
            if heartbeat_api:
                relayer["heartbeat"] = {
                    "api_url": heartbeat_api, "transport": "file-relay",
                    "node_id": "console-" + role, "interval": "2s", "offline_after": "30s",
                }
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
                                 {"name": "relay-psk", "mountPath": "/var/run/secrets/mcpbroker/relay-file-psk",
                                  "readOnly": True},
                                 {"name": "config", "mountPath": "/etc/mcpbroker", "readOnly": True}],
            })
        psk = token_hex(32)
        release.apply(
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": FileRelay.workload_secret_name},
             "stringData": {"RELAY_PSK": psk}},
        )
        release.apply(
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "relay-file-psk"},
             "stringData": {"key": psk}},
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name}, "data": config},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                 "automountServiceAccountToken": False,
                 "securityContext": {"runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532},
                 "containers": containers,
                 "volumes": [{"name": "workspace", "emptyDir": {}},
                             {"name": "relay-psk", "secret": {"secretName": "relay-file-psk"}},
                             {"name": "config", "configMap": {"name": name}}]}}}},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name + "-bridge"},
             "spec": {"selector": labels, "ports": [{"name": "mcp", "port": 8080, "targetPort": "mcp"}]}},
            namespace=release.relay_namespace)
        release.cmd("rollout", "status", "deployment/" + name, "--timeout=120s", namespace=release.relay_namespace)
