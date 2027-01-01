"""Verify that Host deployment provisions and removes a real Broker subprocess."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import socket
import subprocess
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from util.deployment import DeploymentFixture
from util.host import Host
from util.sqlite import SQLite
from verifiers.context import BaseVerifier, Http, Mcp


class E2ES41HostLifecycleVerifier(BaseVerifier):
    name = "host-lifecycle"

    def deploy(self, context):
        self.stack = ExitStack()
        self.workspace = Path(self.stack.enter_context(TemporaryDirectory(prefix="mcpbroker-host-probe-")))
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            self.workload_port = reservation.getsockname()[1]
            listen = f"127.0.0.1:{Host.available_port()}"
            self.api = f"http://{listen}/api"
            path = self.workspace / "mcpbroker.yaml"
            path.write_text(json.dumps({
                "server": {"api": {"bind": listen}},
                "storage": SQLite.storage(self.workspace / ".sqlite/broker.db"),
                "broker": {
                    "import_manifests_on_start": False,
                    "allow_local_commands": False,
                    "allowed_upstream_hosts": [],
                    "deploy": {"mode": "host", "host": {"port_range": f"{self.workload_port}-{self.workload_port}"}},
                },
            }))
            self.api_process = self.stack.enter_context(
                Host.broker(self.binary, path, "api", context.evidence, cwd=self.workspace),
            )
            Http.wait(f"http://{listen}/healthz")

    def init(self, context):
        self.stack.callback(self.remove, self.name)
        result = Http.request(self.api + "/servers", DeploymentFixture.manifest(self.name, "host"), expected=201)
        assert result["status"] == "ready" and result["deployment"] == "host", result
        self.endpoint = result["endpoint"]

    def execute(self, context):
        self.step("Inspect the real Broker subprocess and its configured port", self.verify_process, context)
        self.step("Call the VMS through the Host workload endpoint", self.verify_mcp)
        self.step("Reject a second VMS when the Host port range is exhausted", self.verify_exhaustion)
        self.step("Delete the VMS and verify its process exits", self.verify_removal)

    def verify_process(self, context):
        workspace = (self.workspace / "data/workloads" / f"mcpbroker-{self.name}").resolve()
        expected = [str(self.binary), "broker", "-f", str(workspace / "manifest.yaml"),
                    "--config", str(workspace / "config.yaml")]
        children = subprocess.check_output(["ps", "-axo", "pid=,ppid=,command="], text=True)
        self.pid, = [int(pid) for pid, parent, command in (line.split(None, 2) for line in children.splitlines())
                     if int(parent) == self.api_process.pid and command == " ".join(expected)]
        endpoint = urlsplit(self.endpoint)
        assert (endpoint.hostname, endpoint.port) == ("127.0.0.1", self.workload_port), self.endpoint
        manifest = self.workspace / "data/workloads" / f"mcpbroker-{self.name}" / "manifest.yaml"
        assert manifest.exists(), manifest
        evidence = {"pid": self.pid, "parentPid": self.api_process.pid, "command": expected, "endpoint": self.endpoint}
        (context.evidence / "host-workload.json").write_text(json.dumps(evidence, indent=2) + "\n")

    def verify_mcp(self):
        assert Mcp.call(self.endpoint, DeploymentFixture.tool) == DeploymentFixture.result("host")

    def verify_exhaustion(self):
        extra = "host-port-exhausted"
        self.stack.callback(self.remove, extra)
        result = Http.request(self.api + "/servers", DeploymentFixture.manifest(extra, "host"), expected=503)
        assert "port_range is exhausted" in result["error"], result
        self.remove(extra)

    def verify_removal(self):
        self.remove(self.name)
        assert subprocess.run(["ps", "-p", str(self.pid), "-o", "pid="], capture_output=True).returncode != 0

    def remove(self, name):
        resource = self.api + "/servers/" + name
        if any(row["name"] == name for row in Http.request(self.api + "/servers")):
            Http.request(resource, method="DELETE", expected=204)
        Http.request(resource, expected=404)

    def close(self):
        if hasattr(self, "stack"):
            self.stack.close()
