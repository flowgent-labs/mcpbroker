from util.context import BaseVerifier, Mcp
from util.kubernetes import Kubernetes


class E2ES22PipelineFlinkManifestStdinVerifier(BaseVerifier):
    def execute(self, context):
        manifest = (context.root / "deploy/mcpbroker-relay-server/config/flink-deployment.yaml").read_text()
        manifest = manifest.replace("name: demo", "name: streamed")

        for invalid in (
            "AAAA=AAA",
            Kubernetes.encode_manifest(manifest + "\n---\n" + manifest),
            Kubernetes.encode_manifest(manifest.replace("kind: FlinkDeployment", "kind: ConfigMap")),
            Kubernetes.encode_manifest(manifest.replace("namespace: flink", "namespace: other")),
            Kubernetes.encode_manifest(manifest + "  extra: " + "x" * 65536),
        ):
            response = Mcp.rpc(context.broker, "tools/call", {"name": "k8s_flink_deployment_apply", "arguments": {
                "manifest_stdin_base64": invalid,
            }})
            assert "error" in response or response["result"]["isError"], response

        rejected = Mcp.command(
            context.relay,
            "kubectl_flink",
            ["--namespace=flink", "--request-timeout=25s", "apply", "-f", "-"],
            backend="flink-lifecycle",
            stdin_base64=Kubernetes.encode_manifest(manifest.replace("kind: FlinkDeployment", "kind: ConfigMap")),
        )["error"]
        assert rejected["data"]["reason"] == "permission_denied", rejected

        result = Mcp.call(context.broker, "k8s_flink_deployment_apply", {
            "manifest_stdin_base64": Kubernetes.encode_manifest(manifest),
        })
        assert result["stdout"].strip() == "flinkdeployment/streamed configured", result
        try:
            status = Mcp.call(context.broker, "k8s_flink_deployment_describe", {"name": "streamed"})
            assert "Status: RUNNING" in status["stdout"], status
        finally:
            result = Mcp.call(context.broker, "k8s_flink_deployment_delete", {"name": "streamed"})
            assert "deleted" in result["stdout"], result
