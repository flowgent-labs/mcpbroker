"""Deploy the restricted FILE Relay used by observability verifiers."""

import json
import os
from secrets import token_hex


from util.backend_catalog import BackendCatalog


class RelayManifest:
    @staticmethod
    def definition(endpoint, kind="FILE", mode="PSK"):
        tls = {"mode": mode}
        if mode == "PSK":
            tls["pskSecretRef"] = "relay-file-psk"
        return {"apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer",
                "metadata": {"name": "relay-tunnel"},
                "spec": {"backends": BackendCatalog.from_services([{"name": "relay-tunnel", "kind": "relay",
                                      "tunnel": {"type": kind, "endpoint": endpoint}, "tls": tls}])}}

    @classmethod
    def file(cls, config, endpoint):
        path = config.with_suffix(".vms.json")
        path.write_text(json.dumps(cls.definition(endpoint)))
        return path


class FileRelayBridge:
    name = "file-relay-bridge"
    port = 8080

    @classmethod
    def deploy(cls, release, image, mailbox, vm_path, psk, vms_name):
        labels = {"app": cls.name}
        config = {"relayer": {"bridge": {"listen": f"0.0.0.0:{cls.port}", "timeout": "20s", "poll_interval": "25ms"}},
                  "logging": {"level": "info,mcpbroker_relay::transport::file_queue::stream=debug"}}
        release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": cls.name},
             "data": {"config.json": json.dumps(config),
                      "tunnel.json": json.dumps(RelayManifest.definition("file://" + vm_path))}},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "relay-file-psk"},
             "stringData": {"key": psk}},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": cls.name},
             "spec": {"selector": labels, "ports": [{"port": cls.port}]}},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": cls.name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                 "automountServiceAccountToken": False,
                 "securityContext": {"runAsUser": os.getuid(), "runAsGroup": os.getgid()},
                 "containers": [{"name": "bridge", "image": image, "imagePullPolicy": "Never",
                                 "args": ["relay", "--bridge", "-f", "/etc/fixture/tunnel.json",
                                          "--config", "/etc/fixture/config.json"],
                                 "volumeMounts": [{"name": "config", "mountPath": "/etc/fixture", "readOnly": True},
                                                  {"name": "mailbox", "mountPath": vm_path},
                                                  {"name": "psk", "mountPath": "/var/run/secrets/mcpbroker/relay-file-psk",
                                                   "readOnly": True}],
                                 "readinessProbe": {"httpGet": {"path": "/healthz", "port": cls.port}}}],
                 "volumes": [{"name": "config", "configMap": {"name": cls.name}},
                             {"name": "mailbox", "hostPath": {"path": str(mailbox), "type": "Directory"}},
                             {"name": "psk", "secret": {"secretName": "relay-file-psk"}}]}}}},
            {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": {"name": vms_name},
             "spec": {"podSelector": {"matchLabels": {"mcpbroker/virtual-server": vms_name}},
                      "policyTypes": ["Egress"], "egress": [
                          {"to": [{"podSelector": {"matchLabels": labels}}], "ports": [{"port": cls.port}]},
                          {"to": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "kube-system"}}}],
                           "ports": [{"port": 53, "protocol": "UDP"}, {"port": 53, "protocol": "TCP"}]},
                      ]}},
        )
        release.cmd("rollout", "status", f"deployment/{cls.name}", "--timeout=120s")
        return f"http://{cls.name}:{cls.port}/"


class FileRelay:
    workload_secret_name = "relay-workload-credentials"

    @staticmethod
    def deploy(release, name, image, heartbeat_api=None):
        labels = {"app.kubernetes.io/name": "mcpbroker", "app.kubernetes.io/component": "relay"}
        config = {"relay.vms.json": json.dumps(RelayManifest.definition("file:///workspace/.cache"))}
        containers = []
        for role, port in (("bridge", 9090), ("server", 9091)):
            relayer = {"bridge": {"poll_interval": "25ms"}}
            port_name = "mgmt-" + role
            ports = [{"name": port_name, "containerPort": port}]
            if role == "bridge":
                relayer["bridge"].update(listen="0.0.0.0:8080", timeout="8s")
                ports.append({"name": "mcp", "containerPort": 8080})
            else:
                relayer["backends"] = {"services": [{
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
                "args": ["-c", f"/etc/mcpbroker/{role}.yaml", "relay", "--" + role, "-f", "/etc/mcpbroker/relay.vms.json"],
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
