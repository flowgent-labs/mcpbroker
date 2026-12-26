"""Verify container provisioning, identity and removal through the control-plane API."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import uuid4

from util.context import BaseVerifier, Http, Mcp
from util.docker import Docker
from util.host import Host
from util.sqlite import SQLite


class E2ES31DockerLifecycleVerifier(BaseVerifier):
    def deploy(self, context):
        self.stack = ExitStack()
        workspace = Path(self.stack.enter_context(TemporaryDirectory(prefix="mcpbroker-docker-probe-")))
        image = os.getenv("MCP_BROKER_E2E_IMAGE", "mcpbroker:local")
        socket = Docker.socket()
        Docker.run("image", "inspect", image, "--format", "{{.Id}}")
        binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        listen = f"127.0.0.1:{Host.available_port()}"
        self.api = f"http://{listen}/api"
        path = workspace / "mcpbroker.yaml"
        path.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "storage": SQLite.storage(workspace / ".sqlite/broker.db"),
            "broker": {
                "import_manifests_on_start": False,
                "allow_local_commands": False,
                "allowed_upstream_hosts": [],
                "deploy": {"allowed_modes": ["docker"], "image": image, "startup_timeout_seconds": 40},
            },
        }))
        reports = context.root / "reports/docker-lifecycle"
        reports.mkdir(exist_ok=True)
        self.stack.enter_context(Host.broker(binary, path, "api", reports, {"DOCKER_HOST": socket}))
        Http.wait(f"http://{listen}/healthz")

    def init(self, context):
        self.name = f"docker-lifecycle-{uuid4().hex[:10]}"
        resource = {
            "apiVersion": "mcpbroker.io/v1",
            "kind": "VirtualMCPServer",
            "metadata": {"name": self.name},
            "spec": {
                "deployment": "docker",
                "virtualTools": [{
                    "name": "deployment_identity",
                    "pipeline": [{"id": "result", "kind": "return",
                                  "spec": {"from": '{"deployment":"docker","ready":true}'}}],
                }],
            },
        }
        self.container = "mcpbroker-" + self.name
        self.resource = self.api + "/servers/" + self.name
        self.stack.callback(self.remove)
        result = Http.request(self.api + "/servers", resource, expected=201)
        assert result["status"] == "ready", result
        self.endpoint = result["endpoint"]

    def execute(self, context):
        container = json.loads(Docker.run("container", "inspect", self.container).stdout)[0]
        assert container["Config"]["Entrypoint"] == ["mcpbroker"], container["Config"]["Entrypoint"]
        assert container["Config"]["Cmd"][-3:] == ["broker", "--manifest", "/tmp/mcpbroker-manifest.yaml"], container["Config"]["Cmd"]
        assert container["Config"]["Labels"]["mcpbroker/virtual-server"] == self.name
        assert Mcp.call(self.endpoint, "deployment_identity") == {"deployment": "docker", "ready": True}
        self.remove()
        assert Docker.run("container", "inspect", self.container, check=False).returncode == 1

    def remove(self):
        if any(row["name"] == self.name for row in Http.request(self.api + "/servers")):
            Http.request(self.resource, method="DELETE", expected=204)
        Http.request(self.resource, expected=404)

    def close(self):
        if hasattr(self, "stack"):
            self.stack.close()
