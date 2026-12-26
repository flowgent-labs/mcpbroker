"""Docker and Compose operations on the existing Colima context."""

import os
import subprocess


class Docker:
    command = ("docker", "--context", "colima")

    @classmethod
    def run(cls, *args, check=True, text=False, timeout=20):
        return subprocess.run([*cls.command, *args], capture_output=True, text=text, timeout=timeout, check=check)

    @classmethod
    def socket(cls):
        result = cls.run("context", "inspect", "colima", "--format", "{{.Endpoints.docker.Host}}", text=True)
        socket = result.stdout.strip()
        assert socket.startswith("unix://"), "The verifier requires the Colima Docker socket"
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
        ).returncode
