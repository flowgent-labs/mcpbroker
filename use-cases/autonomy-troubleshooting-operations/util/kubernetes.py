"""Use the existing Colima context and manage fixture processes."""

from contextlib import contextmanager
import os
import socket
import subprocess


def kubectl(*args, namespace=None, payload=None, timeout=35):
    command = ["kubectl", "--context", "colima"]
    if namespace is not None:
        command.extend(["--namespace", namespace])
    return subprocess.run(
        [*command, *args], input=payload, text=True, check=True,
        capture_output=True, timeout=timeout,
    ).stdout


@contextmanager
def process(binary, config, role, evidence, overrides=None):
    env = {key: value for key, value in os.environ.items() if not key.startswith("MCPBROKER__")}
    env.update(overrides or {})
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
