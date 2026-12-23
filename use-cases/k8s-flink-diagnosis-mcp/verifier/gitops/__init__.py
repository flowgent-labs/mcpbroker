"""Exercise the real controller and Kubernetes CR lifecycle on Colima."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import subprocess
from tempfile import TemporaryDirectory
import time
from uuid import uuid4

from verify import call, http, wait

RESOURCE = "virtualmcpservers.mcpbroker.io"


def kubectl(*args, namespace=None, payload=None, timeout=35):
    command = ["kubectl", "--context", "colima"]
    if namespace is not None:
        command.extend(["--namespace", namespace])
    return subprocess.run(
        [*command, *args], input=payload, text=True, check=True,
        capture_output=True, timeout=timeout,
    ).stdout


@contextmanager
def process(binary, config, role, evidence):
    env = {key: value for key, value in os.environ.items() if not key.startswith("MCPBROKER__")}
    with (evidence / f"{role}.log").open("w") as stream:
        child = subprocess.Popen([binary, "-c", config, role], stdout=stream, stderr=subprocess.STDOUT, env=env)
        try:
            yield
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


def available_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def ready(namespace, name, generation):
    deadline = time.monotonic() + 45
    resource = {}
    while time.monotonic() < deadline:
        resource = json.loads(kubectl("get", RESOURCE, name, "-o", "json", namespace=namespace))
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


def lifecycle(context):
    root = context.root.parents[1]
    binary = Path(os.environ.get("MCP_BROKER_BINARY", root / "target/debug/mcp-broker")).resolve(strict=True)
    actual = subprocess.run(["kubectl", "config", "current-context"], check=True, capture_output=True, text=True).stdout.strip()
    if actual != "colima":
        raise ValueError("GitOps verification requires the existing Colima Kubernetes context")
    kubectl("get", "crd", RESOURCE, "-o", "name")
    namespace = f"mcp-broker-e2e-{uuid4().hex[:10]}"
    name = "gitops-lifecycle"
    evidence = context.root / "reports" / "gitops"
    evidence.mkdir(parents=True, exist_ok=True)

    with TemporaryDirectory(prefix="mcp-broker-gitops-") as directory:
        state = Path(directory)
        listen = f"127.0.0.1:{available_port()}"
        api = "http://" + listen
        config = state / "config.yaml"
        config.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "broker": {
                "settings": {"mode": "online"},
                "controller": {"namespace": namespace, "api_url": api, "reconcile_interval_seconds": 2},
                "deploy": {"allowed_modes": ["host"], "state_dir": str(state / "workloads")},
            },
            "storage": {"provider": "SQLite", "sqlite": {"url": "sqlite://" + str(state / ".sqlite" / "broker.db")}},
        }))
        kubectl("create", "namespace", namespace)
        try:
            with process(binary, config, "api", evidence):
                wait(api + "/healthz")
                with process(binary, config, "controller", evidence):
                    try:
                        kubectl("apply", "-f", "-", namespace=namespace, payload=json.dumps(manifest(name, "first")))
                        endpoint = ready(namespace, name, 1)
                        assert call(endpoint, "revision") == "first"
                        server = http(api + "/api/servers/" + name)
                        assert server["management_origin"] == "kubernetes", server
                        kubectl("apply", "-f", "-", namespace=namespace, payload=json.dumps(manifest(name, "second")))
                        assert call(ready(namespace, name, 2), "revision") == "second"
                    finally:
                        kubectl("delete", RESOURCE, name, "--ignore-not-found", "--wait=true", "--timeout=30s", namespace=namespace)
                    http(api + "/api/servers/" + name, expected=404)
        finally:
            kubectl("delete", "namespace", namespace, "--ignore-not-found", "--wait=false")
