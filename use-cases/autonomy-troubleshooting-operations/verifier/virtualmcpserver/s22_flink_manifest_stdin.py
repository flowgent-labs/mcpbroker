from util.flink import FlinkVerifier
from util.verify import call, command, rpc


class E2ES22PipelineFlinkManifestStdinVerifier(FlinkVerifier):
    def execute(self, context):
        manifest = (context.root / "deploy/mcpbroker-relay-server/config/flink-deployment.yaml").read_text()
        manifest = manifest.replace("name: demo", "name: streamed")

        for invalid in (
            "AAAA=AAA",
            self.encode_manifest(manifest + "\n---\n" + manifest),
            self.encode_manifest(manifest.replace("kind: FlinkDeployment", "kind: ConfigMap")),
            self.encode_manifest(manifest.replace("namespace: flink", "namespace: other")),
            self.encode_manifest(manifest + "  extra: " + "x" * 65536),
        ):
            response = rpc(context.broker, "tools/call", {"name": "k8s_flink_deployment_apply", "arguments": {
                "manifest_stdin_base64": invalid,
            }})
            assert "error" in response or response["result"]["isError"], response

        rejected = command(
            context.relay,
            "kubectl_flink",
            ["--namespace=flink", "--request-timeout=25s", "apply", "-f", "-"],
            backend="flink-lifecycle",
            stdin_base64=self.encode_manifest(manifest.replace("kind: FlinkDeployment", "kind: ConfigMap")),
        )["error"]
        assert rejected["data"]["reason"] == "permission_denied", rejected

        request = self.apply_input(manifest)
        result = call(context.broker, request["name"], request["arguments"])
        assert result["stdout"].strip() == "flinkdeployment/streamed configured", result
        try:
            status = call(context.broker, "k8s_flink_deployment_describe", {"name": "streamed"})
            assert "Status: RUNNING" in status["stdout"], status
        finally:
            result = call(context.broker, "k8s_flink_deployment_delete", {"name": "streamed"})
            assert "deleted" in result["stdout"], result
