"""Own an isolated Helm/Kubernetes E2E release on Colima default."""

from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep
from urllib.request import urlopen
from uuid import uuid4

from util.kubernetes import available_port, kubectl


class ScenarioRelease:
    owner = "mcpbroker.io/e2e-owner=autonomy-troubleshooting-operations"

    def __init__(self, case, timeout):
        self.case = case
        self.timeout = timeout
        self.namespace = f"mcpbroker-troubleshooting-{uuid4().hex[:10]}"
        self.stack = ExitStack()
        self.created = False

    def open(self):
        kubectl("create", "namespace", self.namespace)
        self.created = True
        kubectl("label", "namespace", self.namespace, self.owner)
        target = self.case.parents[1] / "target"
        target.mkdir(exist_ok=True)
        path = self.stack.enter_context(TemporaryDirectory(prefix="troubleshooting-e2e-", dir=target))
        self.work = Path(path)
        return self

    def cmd(self, *args, payload=None, timeout=None):
        return kubectl(*args, namespace=self.namespace, payload=payload, timeout=timeout or self.timeout)

    def helm(self, *args):
        return self.run("helm", "--kube-context", "colima", "-n", self.namespace, *args)

    def run(self, *args, **kwargs):
        result = subprocess.run(args, capture_output=True, timeout=self.timeout, **kwargs)
        if result.returncode:
            detail = (result.stderr or result.stdout).decode(errors="replace")[-6000:]
            raise RuntimeError(f"{args[0]} {args[1]} failed with status {result.returncode}\n{detail}")
        return result.stdout

    def apply(self, *objects):
        self.cmd("apply", "-f", "-", payload=json.dumps({"apiVersion": "v1", "kind": "List", "items": objects}))

    def upload_image(self, image, *, refresh=False):
        self.run("docker", "--context", "colima", "image", "inspect", image)
        runtime = kubectl("get", "node", "colima", "-o", "jsonpath={.status.nodeInfo.containerRuntimeVersion}")
        if runtime.startswith("docker://"):
            return
        ctr = ("colima", "-p", "default", "ssh", "--", "sudo", "-n", "k3s", "ctr", "-n", "k8s.io", "images")
        names = self.run(*ctr, "list", "-q").decode().splitlines()
        short = "docker.io/" + (image if "/" in image else "library/" + image)
        if not refresh and (image in names or short in names):
            return
        archive = self.work / "image.tar"
        try:
            self.run("docker", "--context", "colima", "save", "-o", archive, image)
            self.run(*ctr, "import", str(archive))
        finally:
            archive.unlink(missing_ok=True)

    def start_forward(self, resource, remote, health="/healthz"):
        local = available_port()
        url = f"http://127.0.0.1:{local}"
        args = ["kubectl", "--context", "colima", "-n", self.namespace, "port-forward", resource,
                f"{local}:{remote}", "--pod-running-timeout=90s"]
        log = self.work / f"{resource.replace('/', '-')}-{local}.log"
        deadline = monotonic() + min(self.timeout, 120)
        with log.open("w") as stream:
            while monotonic() < deadline:
                child = subprocess.Popen(args, stdout=stream, stderr=subprocess.STDOUT)
                self.stack.callback(self.stop, child)
                while child.poll() is None and monotonic() < deadline:
                    try:
                        with urlopen(url + health, timeout=3) as response:
                            if response.status == 200:
                                return url
                    except OSError:
                        sleep(0.5)
                sleep(1)
        raise TimeoutError(f"Port-forward {resource} did not become ready\n{log.read_text()[-4000:]}")

    def close(self):
        try:
            if self.created:
                # Keep the controller running until its workload finalizers finish.
                self.finish_workloads()
        finally:
            try:
                if self.created:
                    kubectl("delete", "namespace", self.namespace, "--ignore-not-found", "--wait=false")
            finally:
                self.stack.close()

    def finish_workloads(self):
        self.cmd("delete", "virtualmcpservers", "--all", "--ignore-not-found", "--timeout=120s", timeout=135)
        chart = "flink-operator-" + self.namespace[-10:]
        releases = json.loads(self.helm("list", "--all", "-o", "json"))
        if any(release["name"] == chart for release in releases):
            self.cmd("delete", "flinkdeployments", "--all", "--ignore-not-found", "--timeout=120s", timeout=135)
            self.helm("uninstall", chart, "--timeout", "45s")

    @staticmethod
    def stop(child):
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)

    @classmethod
    def cleanup_owned(cls, case, timeout):
        result = json.loads(kubectl("get", "namespace", "-l", cls.owner, "-o", "json"))
        for item in result["items"]:
            namespace = item["metadata"]["name"]
            release = cls(case, timeout)
            release.namespace = namespace
            release.created = True
            release.close()
        return 0
