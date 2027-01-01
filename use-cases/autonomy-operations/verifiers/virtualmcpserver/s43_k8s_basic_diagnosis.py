import shutil

from util.canonical_command_vms import CommandVmsVerifier
from verifiers.context import E2EImagesDefinitions


class E2ES43K8sBasicDiagnosisVerifier(CommandVmsVerifier):
    manifest_name = "k8s-basic-diagnosis"
    prompt = "Check the live deployment and pods for the Kubernetes diagnostics fixture."
    workload = "diagnostic-workload"
    command_environment = {"MCP_RELAY_COMMAND_ENV_KUBE_LOG_LEVEL": "1"}

    def deploy(self, context):
        super().deploy(context)
        image = E2EImagesDefinitions.reference("python")
        self.release.upload_image(image)
        labels = {"app": self.workload}
        self.release.apply({
            "apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": self.workload},
            "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                "automountServiceAccountToken": False,
                "containers": [{"name": "fixture", "image": image, "imagePullPolicy": "Never",
                                "command": ["python", "-m", "http.server", "8080"]}],
            }}}},
        )
        self.release.cmd("rollout", "status", f"deployment/{self.workload}", "--timeout=90s")

    def command_policy(self, spec):
        namespace = self.release.namespace
        kubeconfig = self.release.scoped_kubeconfig("diagnostics-reader", namespace, [
            {"apiGroups": ["apps"], "resources": ["deployments"], "verbs": ["get", "list"]},
            {"apiGroups": [""], "resources": ["pods"], "verbs": ["get", "list"]},
        ], context="diagnostics")
        for tool in spec["virtualTools"]:
            properties = tool["inputSchema"]["properties"]
            properties["namespace"].update(enum=[namespace], default=namespace)
            properties["kube_context"].update(enum=["diagnostics"], default="diagnostics")
        args = [f"--namespace={namespace}", "--request-timeout=15s", "--context=diagnostics", "get"]
        return {"rules": {
            "kubectl": {"program": shutil.which("kubectl"), "env": {"KUBECONFIG": str(kubeconfig)},
                        "argv": [[*args, resource, "-o", "wide"] for resource in ("deployments.apps", "pods")]},
        }}

    def execute(self, context):
        deployments, pods = self.run_workflow(context, variables={"namespace": self.release.namespace})
        assert deployments["exit_code"] == pods["exit_code"] == 0, (deployments, pods)
        assert any(line.split()[:2] == [self.workload, "1/1"] for line in deployments["stdout"].splitlines()), deployments
        assert any(row[0].startswith(self.workload + "-") and row[1:3] == ["1/1", "Running"]
                   for row in (line.split() for line in pods["stdout"].splitlines()) if len(row) >= 3), pods
