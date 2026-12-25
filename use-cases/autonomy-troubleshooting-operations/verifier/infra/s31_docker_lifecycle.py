"""Verify container provisioning, identity and removal through the control-plane API."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from uuid import uuid4

import yaml

from util.kubernetes import available_port, process
from util.verify import call, http, wait
from util.context import BaseVerifier


class E2ES31DockerLifecycleVerifier(BaseVerifier):
    def deploy(self, context):
        self.stack = ExitStack()
        workspace = Path(self.stack.enter_context(TemporaryDirectory(prefix="mcpbroker-docker-probe-")))
        image = os.getenv("MCP_BROKER_E2E_IMAGE", "mcpbroker:local")
        socket = self.docker("context", "inspect", "colima", "--format", "{{.Endpoints.docker.Host}}").stdout.strip()
        assert socket.startswith("unix://"), "The verifier requires the Colima Docker socket"
        self.docker("image", "inspect", image, "--format", "{{.Id}}")
        binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        listen = f"127.0.0.1:{available_port()}"
        self.api = f"http://{listen}/api"
        path = workspace / "mcpbroker.yaml"
        path.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "storage": {"sqlite": {"url": "sqlite://" + str(workspace / ".sqlite/broker.db")}},
            "broker": {
                "settings": {"mode": "online"},
                "deploy": {"allowed_modes": ["docker"], "image": image, "startup_timeout_seconds": 40},
            },
        }))
        reports = context.root / "reports/docker-lifecycle"
        reports.mkdir(exist_ok=True)
        self.stack.enter_context(process(binary, path, "api", reports, {"DOCKER_HOST": socket}))
        wait(f"http://{listen}/healthz")

    def init(self, context):
        catalog = context.root / "deploy/mcpbroker-api/config/manifests/mcpserver/docker-lifecycle.v1.virtualmcpserver.yaml"
        resource = yaml.safe_load(catalog.read_text())
        self.name = f"docker-lifecycle-{uuid4().hex[:10]}"
        resource["metadata"]["name"] = self.name
        self.container = "mcpbroker-" + self.name
        self.resource = self.api + "/servers/" + self.name
        self.stack.callback(self.remove)
        result = http(self.api + "/servers", resource, expected=201)
        assert result["status"] == "ready", result
        self.endpoint = result["endpoint"]

    def execute(self, context):
        container = json.loads(self.docker("container", "inspect", self.container).stdout)[0]
        assert container["Config"]["Entrypoint"] == ["mcpbroker"], container["Config"]["Entrypoint"]
        assert container["Config"]["Cmd"][-1] == "broker", container["Config"]["Cmd"]
        assert container["Config"]["Labels"]["mcpbroker/virtual-server"] == self.name
        assert call(self.endpoint, "deployment_identity") == {"deployment": "docker", "ready": True}
        self.remove()
        assert self.docker("container", "inspect", self.container, check=False).returncode == 1

    def remove(self):
        if any(row["name"] == self.name for row in http(self.api + "/servers")):
            http(self.resource, method="DELETE", expected=204)
        http(self.resource, expected=404)

    def close(self):
        if hasattr(self, "stack"):
            self.stack.close()

    @staticmethod
    def docker(*args, check=True):
        return subprocess.run(["docker", "--context", "colima", *args], text=True, capture_output=True,
                              timeout=20, check=check)
