"""Local workload processes and loopback ports."""

from contextlib import contextmanager
import os
import socket
import subprocess
import time


class Host:
    @staticmethod
    def available_port():
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            return listener.getsockname()[1]

    @staticmethod
    def stop(child, timeout=5):
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()

    @classmethod
    @contextmanager
    def service(cls, args, address=None, *, env=None, cwd=None, log=None, shutdown_timeout=3):
        child = subprocess.Popen(args, env=env, cwd=cwd,
                                 stdout=subprocess.DEVNULL if log is None else log,
                                 stderr=None if log is None else subprocess.STDOUT)
        try:
            if address is not None:
                for _ in range(200):
                    try:
                        with socket.create_connection(("127.0.0.1", address), timeout=0.2):
                            break
                    except OSError:
                        assert child.poll() is None, args
                        time.sleep(0.05)
                else:
                    raise TimeoutError(f"Service did not listen on loopback port {address}")
            yield child
        finally:
            cls.stop(child, shutdown_timeout)

    @classmethod
    @contextmanager
    def broker(cls, binary, config, role, evidence, overrides=None, *, cwd=None):
        prefixes = ("MCPBROKER__", "SERVER__", "CONTROLLER__", "BROKER__", "RELAYER__", "MGMT__",
                    "STORAGE__", "CACHE__", "LOGGING__")
        env = {key: value for key, value in os.environ.items() if not key.startswith(prefixes)}
        env.update(overrides or {})
        with (evidence / f"{role}.log").open("w") as stream:
            with cls.service([binary, "-c", config, role], env=env, cwd=cwd, log=stream, shutdown_timeout=8) as child:
                yield child
