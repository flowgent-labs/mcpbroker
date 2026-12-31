"""Verify container provisioning, identity and removal through the control-plane API."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import uuid4

from verifiers.context import BaseVerifier, E2EImagesDefinitions, Http, Mcp
from util.deployment import DeploymentFixture
from util.docker import Docker
from util.host import Host
from util.sqlite import SQLite


class E2ES31DockerLifecycleVerifier(BaseVerifier):
    def deploy(self, context):
        self.stack = ExitStack()
        workspace = Path(self.stack.enter_context(TemporaryDirectory(prefix="mcpbroker-docker-probe-")))
        image = E2EImagesDefinitions.reference("mcpbroker")
        socket = Docker.socket()
        Docker.run("image", "inspect", image, "--format", "{{.Id}}")
        binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        listen = f"127.0.0.1:{Host.available_port()}"
        self.api = f"http://{listen}/api"
        path = workspace / "mcpbroker.yaml"
        path.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "storage": SQLite.storage(workspace / ".sqlite/broker.db"),
            "controller": {"reconcile": {"startup_timeout_seconds": 40}},
            "broker": {
                "import_manifests_on_start": False,
                "allow_local_commands": False,
                "allowed_upstream_hosts": [],
                "deploy": {"mode": "docker", "docker": {"image": image}},
            },
        }))
        self.stack.enter_context(Host.broker(binary, path, "api", context.evidence, {"DOCKER_HOST": socket},
                                             cwd=workspace))
        Http.wait(f"http://{listen}/healthz")

    def init(self, context):
        self.name = f"docker-lifecycle-{uuid4().hex[:10]}"
        resource = DeploymentFixture.manifest(self.name, "docker")
        self.container = "mcpbroker-" + self.name
        self.resource = self.api + "/servers/" + self.name
        self.stack.callback(self.remove)
        result = Http.request(self.api + "/servers", resource, expected=201)
        assert result["status"] == "ready" and result["deployment"] == "docker", result
        self.endpoint = result["endpoint"]

    def execute(self, context):
        self.step("Inspect the real container and broker startup arguments", self.verify_container, context)
        self.step("Call the VMS through the Docker workload endpoint", self.verify_mcp)
        self.step("Delete the VMS and verify its container is removed", self.verify_removal)

    def verify_container(self, context):
        container = json.loads(Docker.run("container", "inspect", self.container).stdout)[0]
        config = container["Config"]
        assert container["State"]["Running"], container["State"]
        assert config["Entrypoint"] == ["mcpbroker"], config["Entrypoint"]
        assert config["Cmd"] == ["broker", "-f", "/etc/mcpbroker-instance/manifest.yaml",
                                 "--config", "/etc/mcpbroker-instance/config.yaml"], config["Cmd"]
        assert config["Labels"]["mcpbroker/virtual-server"] == self.name
        evidence = {"container": container["Id"], "command": config["Entrypoint"] + config["Cmd"],
                    "endpoint": self.endpoint}
        (context.evidence / "docker-workload.json").write_text(json.dumps(evidence, indent=2) + "\n")

    def verify_mcp(self):
        assert Mcp.call(self.endpoint, DeploymentFixture.tool) == DeploymentFixture.result("docker")

    def verify_removal(self):
        self.remove()
        assert Docker.run("container", "inspect", self.container, check=False).returncode == 1

    def remove(self):
        if any(row["name"] == self.name for row in Http.request(self.api + "/servers")):
            Http.request(self.resource, method="DELETE", expected=204)
        Http.request(self.resource, expected=404)

    def close(self):
        if hasattr(self, "stack"):
            self.stack.close()
