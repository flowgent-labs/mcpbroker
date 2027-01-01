"""Register VMS fixtures through the real Kubernetes controller."""

from base64 import b64encode
import json
import os
from pathlib import Path
from secrets import token_bytes

from util.host import Host
from util.kubernetes import Kubernetes
from util.sqlite import SQLite
from verifiers.context import Http


class ManagedVms:
    port = 8081

    def __init__(self, context, release, image, *, log_level="info", broker_settings=None):
        self.release = release
        self.evidence = context.evidence
        release.upload_image(image)
        binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        listen = f"127.0.0.1:{Host.available_port()}"
        self.api = f"http://{listen}"
        config = release.work / "managed-vms.yaml"
        config.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "logging": {"level": log_level},
            "storage": SQLite.storage(release.work / ".sqlite/managed-vms.db"),
            "controller": {
                "namespace": release.namespace,
                "watch_namespaces": [release.namespace],
                "api_url": self.api,
                "health": {"bind": f"127.0.0.1:{Host.available_port()}"},
                "reconcile": {"startup_timeout_seconds": 120},
                "request_timeout_seconds": 150,
            },
            "broker": {
                "import_manifests_on_start": False,
                "allow_local_commands": False,
                "deploy": {
                    "mode": "kubernetes",
                    "kubernetes": {"ingress": "none", "image": image,
                                   "kube_auth": Kubernetes.kubeconfig(), "workload_prefix": release.prefix},
                },
                **(broker_settings or {}),
            },
        }))
        environment = {"BROKER__MASTER_KEY": b64encode(token_bytes(32)).decode()}
        release.stack.enter_context(Host.broker(binary, config, "api", context.evidence,
                                                environment, cwd=release.work))
        Http.wait(self.api + "/healthz")
        release.stack.enter_context(Host.broker(binary, config, "controller", context.evidence, cwd=release.work))

    def register(self, resource, credentials=None):
        name = resource["metadata"]["name"]
        if credentials:
            reference = resource["spec"].setdefault("secretRef", name)
            Http.request(self.api + "/api/secrets", {"name": reference, "values": credentials}, expected=201)
        self.release.apply(resource)
        self.release.wait_for_virtual_server(name)
        observed = json.loads(self.release.cmd("get", "virtualmcpserver", name, "-o", "json"))
        generation = observed["metadata"]["generation"]
        assert observed["status"]["observedGeneration"] == generation, observed["status"]
        assert "mcpbroker.io/workload" in observed["metadata"].get("finalizers", ()), observed["metadata"]
        workload = self.release.workload(name)
        deployment = json.loads(self.release.cmd("get", "deployment", workload, "-o", "json"))
        container = deployment["spec"]["template"]["spec"]["containers"][0]
        assert container["command"] == ["mcpbroker"]
        assert container["args"] == ["broker", "-f", "/etc/mcpbroker-instance/manifest.yaml",
                                     "--config", "/etc/mcpbroker-instance/config.yaml"], container["args"]
        server = Http.request(f"{self.api}/api/servers/{name}")
        assert server["management_origin"] == server["deployment"] == "kubernetes", server
        evidence = {"namespace": self.release.namespace, "uid": observed["metadata"]["uid"],
                    "generation": generation, "deployment": workload, "command": container["command"] + container["args"],
                    "endpoint": observed["status"]["endpoint"]}
        (self.evidence / f"controller-{name}.json").write_text(json.dumps(evidence, indent=2) + "\n")
        return self.release.start_forward(f"service/{workload}", self.port) + "/mcp"

    def cluster_endpoint(self, name):
        return f"http://{self.release.workload(name)}:{self.port}/mcp"
