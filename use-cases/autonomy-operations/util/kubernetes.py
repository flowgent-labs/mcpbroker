"""Kubernetes resources and isolated Helm releases in Colima."""

from base64 import b64encode
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep
from urllib.request import urlopen

from util.docker import Docker
from util.host import Host


class Kubernetes:
    @staticmethod
    def kubeconfig():
        return os.getenv("KUBECONFIG") or str(Path.home() / ".kube" / "config")

    context = os.getenv("MCPBROKER_E2E_KUBE_CONTEXT", "colima")

    @classmethod
    def run(cls, *args, namespace=None, payload=None, timeout=35):
        command = ["kubectl", "--context", cls.context]
        if namespace is not None:
            command.extend(["--namespace", namespace])
        return subprocess.run(
            [*command, *args], input=payload, text=True, check=True,
            capture_output=True, timeout=timeout,
        ).stdout

    @staticmethod
    def encode_manifest(manifest):
        return b64encode(manifest.encode()).decode("ascii")


class ScenarioRelease:
    owner = "mcpbroker.io/e2e-owner=autonomy-operations"
    prefix = "e2e-mcpbroker"
    namespace = prefix + "-system"
    relay_namespace = prefix + "-relay"
    mock_namespace = prefix + "-mock"

    def __init__(self, case, timeout):
        self.case = case
        self.timeout = timeout
        self.stack = ExitStack()
        self.created = []

    def open(self, *additional_namespaces):
        label, value = self.owner.split("=", 1)
        for name in (self.namespace, *additional_namespaces):
            Kubernetes.run("create", "-f", "-", payload=json.dumps({"apiVersion": "v1", "kind": "Namespace",
                           "metadata": {"name": name, "labels": {label: value}}}))
            self.created.append(name)
        target = self.case.parents[1] / "target"
        target.mkdir(exist_ok=True)
        path = self.stack.enter_context(TemporaryDirectory(prefix="troubleshooting-e2e-", dir=target))
        self.work = Path(path)
        return self

    def cmd(self, *args, namespace=None, payload=None, timeout=None):
        return Kubernetes.run(*args, namespace=namespace or self.namespace, payload=payload, timeout=timeout or self.timeout)

    def helm(self, *args, namespace=None):
        return self.run("helm", "--kube-context", Kubernetes.context, "-n", namespace or self.namespace, *args)

    def run(self, *args, **kwargs):
        result = subprocess.run(args, capture_output=True, timeout=self.timeout, **kwargs)
        if result.returncode:
            detail = (result.stderr or result.stdout).decode(errors="replace")[-6000:]
            raise RuntimeError(f"{args[0]} {args[1]} failed with status {result.returncode}\n{detail}")
        return result.stdout

    def apply(self, *objects, namespace=None):
        self.cmd("apply", "-f", "-", namespace=namespace,
                 payload=json.dumps({"apiVersion": "v1", "kind": "List", "items": objects}))

    def scoped_kubeconfig(self, identity, namespace, rules, *, context):
        self.apply(
            {"apiVersion": "v1", "kind": "ServiceAccount", "metadata": {"name": identity}},
            {"apiVersion": "rbac.authorization.k8s.io/v1", "kind": "Role", "metadata": {"name": identity},
             "rules": rules},
            {"apiVersion": "rbac.authorization.k8s.io/v1", "kind": "RoleBinding", "metadata": {"name": identity},
             "roleRef": {"apiGroup": "rbac.authorization.k8s.io", "kind": "Role", "name": identity},
             "subjects": [{"kind": "ServiceAccount", "name": identity}]},
            namespace=namespace,
        )
        token = self.cmd("create", "token", identity, "--duration=20m", namespace=namespace).strip()
        args = ("config", "view", "--minify", "--flatten", "--raw")
        server = Kubernetes.run(*args, "-o", "jsonpath={.clusters[0].cluster.server}")
        ca = Kubernetes.run(*args, "-o", "jsonpath={.clusters[0].cluster.certificate-authority-data}")
        path = self.work / f"{identity}.kubeconfig"
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as stream:
            json.dump({"apiVersion": "v1", "kind": "Config", "current-context": context,
                       "clusters": [{"name": "fixture", "cluster": {"server": server, "certificate-authority-data": ca}}],
                       "users": [{"name": identity, "user": {"token": token}}],
                       "contexts": [{"name": context, "context": {"cluster": "fixture", "user": identity,
                                                                 "namespace": namespace}}]}, stream)
        return path

    @classmethod
    def workload(cls, name):
        return f"{cls.prefix}-{name}"

    @staticmethod
    def hostname(service, namespace):
        return f"{service}.{namespace}.svc.cluster.local"

    def upload_image(self, image, *, refresh=False):
        Docker.ensure_image(image, timeout=self.timeout)
        nodes = json.loads(Kubernetes.run("get", "nodes", "-o", "json"))["items"]
        if len(nodes) != 1:
            raise RuntimeError("E2E requires a single Kubernetes node for locally loaded images")
        runtime = nodes[0]["status"]["nodeInfo"]["containerRuntimeVersion"]
        if runtime.startswith("docker://"):
            return
        if Kubernetes.context != "colima":
            raise RuntimeError("The E2E Kubernetes node must share the Docker image store")
        ctr = ("colima", "-p", "default", "ssh", "--", "sudo", "-n", "k3s", "ctr", "-n", "k8s.io", "images")
        names = self.run(*ctr, "list", "-q").decode().splitlines()
        short = "docker.io/" + (image if "/" in image else "library/" + image)
        if not refresh and (image in names or short in names):
            return
        archive = self.work / "image.tar"
        try:
            Docker.run("save", "-o", archive, image, timeout=self.timeout)
            self.run(*ctr, "import", str(archive))
        finally:
            archive.unlink(missing_ok=True)

    def start_forward(self, resource, remote, health="/healthz", namespace=None, *, local_port=None):
        local = local_port if local_port is not None else Host.available_port()
        url = f"http://127.0.0.1:{local}"
        args = ["kubectl", "--context", Kubernetes.context, "-n", namespace or self.namespace, "port-forward", resource,
                f"{local}:{remote}", "--pod-running-timeout=90s"]
        log = self.work / f"{resource.replace('/', '-')}-{local}.log"
        deadline = monotonic() + min(self.timeout, 120)
        with log.open("w") as stream:
            while monotonic() < deadline:
                child = subprocess.Popen(args, stdout=stream, stderr=subprocess.STDOUT)
                self.stack.callback(Host.stop, child)
                while child.poll() is None and monotonic() < deadline:
                    try:
                        with urlopen(url + health, timeout=3) as response:
                            if response.status == 200:
                                return url
                    except OSError:
                        sleep(0.5)
                sleep(1)
        raise TimeoutError(f"Port-forward {resource} did not become ready\n{log.read_text()[-4000:]}")

    def wait_for_virtual_server(self, name):
        status = {}
        deadline = monotonic() + 165
        while monotonic() < deadline:
            try:
                resource = self.cmd("get", "virtualmcpserver", name, "-o", "json", timeout=10)
                status = json.loads(resource).get("status", {})
                if any(condition["type"] == "Ready" and condition["status"] == "True"
                       for condition in status.get("conditions", [])):
                    return
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                pass
            sleep(1)
        raise TimeoutError(f"{name} was not reconciled: {status}")

    def register(self, resource):
        name = resource["metadata"]["name"]
        self.apply(resource)
        self.wait_for_virtual_server(name)
        return self.start_forward("service/" + self.workload(name), 8081) + "/mcp"

    def close(self):
        try:
            if self.created:
                KubernetesCleaner(self).cleanup(self.created)
        finally:
            self.stack.close()


class KubernetesCleaner:
    """Delete E2E workloads while the controllers responsible for their finalizers are running."""

    def __init__(self, release):
        self.release = release

    def cleanup(self, names=None):
        resources = json.loads(Kubernetes.run("get", "namespace", "-l", self.release.owner, "-o", "json"))["items"]
        selected = [item for item in resources if names is None or item["metadata"]["name"] in names]
        namespaces = [item["metadata"]["name"] for item in selected]
        for item in selected:
            namespace = item["metadata"]["name"]
            if not item["metadata"].get("deletionTimestamp"):
                self.delete_resources(namespace)
        self.delete_gateway_workloads(namespaces)
        if names is None:
            try:
                Kubernetes.run("delete", "gatewayclasses", "-l", self.release.owner, "--ignore-not-found", "--wait=false")
            except subprocess.CalledProcessError as error:
                if "doesn't have a resource type" not in error.stderr:
                    raise
        for namespace in namespaces:
            for release in json.loads(self.release.helm("list", "--all", "-o", "json", namespace=namespace)):
                self.release.helm("uninstall", release["name"], "--no-hooks", "--timeout", "30s", namespace=namespace)
        if namespaces:
            self.delete_namespaces(namespaces)
        return 0

    def delete_resources(self, namespace):
        for resource in ("virtualmcpservers.mcpbroker.io", "flinkdeployments.flink.apache.org",
                         "gateways.gateway.networking.k8s.io"):
            try:
                self.release.cmd("delete", resource, "--all", "--ignore-not-found", "--timeout=25s",
                                 namespace=namespace, timeout=35)
            except subprocess.CalledProcessError as error:
                if not any(detail in error.stderr for detail in ("doesn't have a resource type", "timed out waiting")):
                    raise

    @staticmethod
    def delete_gateway_workloads(namespaces):
        if not namespaces:
            return
        selector = "gateway.envoyproxy.io/owning-gateway-namespace in (" + ",".join(namespaces) + ")"
        objects = json.loads(Kubernetes.run("get", "deployment,service", "-A", "-l", selector, "-o", "json"))["items"]
        for item in objects:
            metadata = item["metadata"]
            Kubernetes.run("delete", item["kind"].lower(), metadata["name"], "--ignore-not-found", "--wait=false",
                           namespace=metadata["namespace"])

    def delete_namespaces(self, namespaces):
        try:
            Kubernetes.run("delete", "namespace", *namespaces, "--ignore-not-found", "--timeout=60s", timeout=70)
        except subprocess.CalledProcessError as error:
            if "timed out waiting" not in error.stderr:
                raise
            for name in namespaces:
                raw = Kubernetes.run("get", "namespace", name, "--ignore-not-found", "-o", "json")
                if raw:
                    namespace = json.loads(raw)
                    label, value = self.release.owner.split("=", 1)
                    metadata = namespace["metadata"]
                    if not metadata.get("deletionTimestamp") or metadata.get("labels", {}).get(label) != value:
                        raise RuntimeError(f"Cannot finalize {name} without the terminating E2E owner")
                    Kubernetes.run("delete", "deployment,statefulset,daemonset,job,service", "--all",
                                   "--ignore-not-found", "--wait=false", namespace=name)
                    Kubernetes.run("delete", "pods", "--all", "--ignore-not-found", "--wait=false", "--force",
                                   "--grace-period=0", namespace=name)
                    namespace["spec"]["finalizers"] = []
                    Kubernetes.run("replace", "--raw", f"/api/v1/namespaces/{name}/finalize", "-f", "-",
                                   payload=json.dumps(namespace))
            Kubernetes.run("wait", "--for=delete", *(f"namespace/{name}" for name in namespaces),
                           "--timeout=30s", timeout=40)
