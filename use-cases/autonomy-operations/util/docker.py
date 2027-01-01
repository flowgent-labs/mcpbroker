"""Docker and Compose operations on the existing Colima context."""

from base64 import b64encode
import json
import os
from pathlib import Path
from secrets import token_bytes, token_hex
import subprocess

from verifiers.context import E2EImagesDefinitions


class Docker:
    context = os.getenv("MCPBROKER_E2E_DOCKER_CONTEXT", "colima")
    command = ("docker", "--context", context)
    fixture_relay_psk = token_hex(32)
    fixture_master_key = b64encode(token_bytes(32)).decode()

    @classmethod
    def run(cls, *args, check=True, text=False, timeout=20):
        return subprocess.run([*cls.command, *args], capture_output=True, text=text, timeout=timeout, check=check)

    @classmethod
    def ensure_image(cls, image, *, timeout):
        if not E2EImagesDefinitions.is_published(image):
            cls.run("image", "inspect", image, timeout=timeout)
        elif cls.run("image", "inspect", image, timeout=timeout, check=False).returncode:
            print(f"  Pull {image}", flush=True)
            cls.run("pull", image, timeout=timeout)

    @classmethod
    def socket(cls):
        result = cls.run("context", "inspect", cls.context, "--format", "{{.Endpoints.docker.Host}}", text=True)
        socket = result.stdout.strip()
        assert socket.startswith("unix://"), "The verifier requires a local Docker socket"
        return socket

    @classmethod
    def compose(cls, case, *arguments, timeout, project=None, override=None):
        project = project or os.getenv("COMPOSE_PROJECT_NAME", case.name)
        files = ["-f", "deploy/docker-compose.yaml"]
        if override:
            files.extend(["-f", str(override)])
        return subprocess.run(
            [*cls.command, "compose", "--project-name", project, *files, *arguments],
            cwd=case, check=False, timeout=timeout,
            env={"MCPBROKER_E2E_RELAY_PSK": cls.fixture_relay_psk, "MCPBROKER_E2E_MASTER_KEY": cls.fixture_master_key,
                 **os.environ, **E2EImagesDefinitions.compose_environment()},
        ).returncode

    @classmethod
    def cleanup(cls, case, timeout):
        compose_file = (case / "deploy/docker-compose.yaml").resolve()
        running = cls.run("compose", "ls", "--all", "--format", "json", timeout=timeout, text=True)
        projects = {project["Name"] for project in json.loads(running.stdout)
                    if compose_file in {Path(path).resolve() for path in project["ConfigFiles"].split(",")}}
        projects.add(os.getenv("COMPOSE_PROJECT_NAME", case.name))
        status = 0
        for project in sorted(projects):
            if cls.compose(case, "down", "--volumes", "--remove-orphans", project=project, timeout=timeout):
                status = 1
        standalone = cls.run("ps", "-aq", "--filter", "label=mcpbroker/virtual-server", "--filter",
                             "name=^/mcpbroker-docker-lifecycle-[0-9a-f]{10}$", text=True, timeout=timeout)
        if containers := standalone.stdout.splitlines():
            cls.run("rm", "-f", *containers, timeout=timeout)
        return status
