"""Exercise the real controller and Kubernetes CR lifecycle on Colima."""

import json
import os
from pathlib import Path
from contextlib import ExitStack
from tempfile import TemporaryDirectory
import time
from uuid import uuid4

from util.context import BaseVerifier, Http, Mcp
from util.host import Host
from util.kubernetes import Kubernetes
from util.sqlite import SQLite

RESOURCE = "virtualmcpservers.mcpbroker.io"


class E2ES23GitopsResourceLifecycleVerifier(BaseVerifier):
    name = "gitops-lifecycle"
    @staticmethod
    def ready(namespace, name, generation):
        deadline = time.monotonic() + 45
        resource = {}
        while time.monotonic() < deadline:
            resource = json.loads(Kubernetes.run("get", RESOURCE, name, "-o", "json", namespace=namespace))
            status = resource.get("status", {})
            condition = next((value for value in status.get("conditions", []) if value["type"] == "Ready"), {})
            if (
                status.get("observedGeneration") == generation
                and condition.get("status") == "True"
                and condition.get("observedGeneration") == generation
                and status.get("endpoint")
            ):
                assert "mcpbroker.io/workload" in resource["metadata"].get("finalizers", []), resource
                return status["endpoint"]
            time.sleep(0.5)
        raise TimeoutError(resource.get("status", {}))

    @staticmethod
    def manifest(name, message):
        return {
            "apiVersion": "mcpbroker.io/v1",
            "kind": "VirtualMCPServer",
            "metadata": {"name": name},
            "spec": {
                "deployment": "host",
                "virtualTools": [{
                    "name": "revision",
                    "pipeline": [{"id": "result", "kind": "return", "spec": {"expr": json.dumps(message)}}],
                }],
            },
        }



    def deploy(self, context):
        binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        Kubernetes.run("get", "crd", RESOURCE, "-o", "name")
        self.stack = ExitStack()
        self.namespace = f"mcpbroker-e2e-{uuid4().hex[:10]}"
        evidence = context.root / "reports" / "gitops"
        evidence.mkdir(parents=True, exist_ok=True)
        state = Path(self.stack.enter_context(TemporaryDirectory(prefix="mcpbroker-gitops-")))
        listen = f"127.0.0.1:{Host.available_port()}"
        self.api = "http://" + listen
        config = state / "config.yaml"
        config.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "broker": {
                "import_manifests_on_start": False,
                "allow_local_commands": False,
                "allowed_upstream_hosts": [],
                "controller": {"namespace": self.namespace, "api_url": self.api, "reconcile_interval_seconds": 2},
                "deploy": {"allowed_modes": ["host"], "state_dir": str(state / "workloads")},
            },
            "storage": SQLite.storage(state / ".sqlite" / "broker.db"),
        }))
        Kubernetes.run("create", "namespace", self.namespace)
        self.stack.callback(Kubernetes.run, "delete", "namespace", self.namespace, "--ignore-not-found", "--wait=false")
        self.stack.enter_context(Host.broker(binary, config, "api", evidence))
        Http.wait(self.api + "/healthz")
        self.stack.enter_context(Host.broker(binary, config, "controller", evidence))
        self.stack.callback(self.delete_resource)

    def init(self, context):
        Kubernetes.run("apply", "-f", "-", namespace=self.namespace, payload=json.dumps(self.manifest(self.name, "first")))

    def execute(self, context):
        endpoint = self.ready(self.namespace, self.name, 1)
        assert Mcp.call(endpoint, "revision") == "first"
        api_url = self.api + "/api/servers/" + self.name
        server = Http.request(api_url)
        assert server["management_origin"] == "kubernetes", server
        Kubernetes.run("apply", "-f", "-", namespace=self.namespace, payload=json.dumps(self.manifest(self.name, "second")))
        assert Mcp.call(self.ready(self.namespace, self.name, 2), "revision") == "second"
        self.delete_resource()
        Http.request(api_url, expected=404)

    def delete_resource(self):
        Kubernetes.run("delete", RESOURCE, self.name, "--ignore-not-found", "--wait=true", "--timeout=30s", namespace=self.namespace)

    def close(self):
        if getattr(self, "stack", None) is not None:
            self.stack.close()
