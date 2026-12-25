from util.context import BaseVerifier, Mcp
from util.kubernetes import Kubernetes


class E2ES21PipelineLifecycleDiagnosticsVerifier(BaseVerifier):
    def execute(self, context):
        manifest = (context.root / "deploy/mcpbroker-relay-server/config/flink-deployment.yaml").read_text()
        result = Mcp.call(context.broker, "k8s_flink_deployment_apply", {
            "manifest_stdin_base64": Kubernetes.encode_manifest(manifest),
        })
        assert "configured" in result["stdout"], result
        try:
            status = Mcp.call(context.broker, "k8s_flink_deployment_describe", {"name": "demo"})
            assert "Status: RUNNING" in status["stdout"], status
            logs = Mcp.call(context.broker, "k8s_flink_deployment_logs")
            assert "reconciliation complete" in logs["stdout"], logs
            events = Mcp.call(context.mcp("k8s-basic-diagnosis-mcp"), "k8s_basic_event_list", {"namespace": "flink"})
            assert "FixtureRestart" in events["stdout"], events
        finally:
            result = Mcp.call(context.broker, "k8s_flink_deployment_delete", {"name": "demo"})
            assert "deleted" in result["stdout"], result
        assert Mcp.call(context.broker, "k8s_flink_deployment_list") == []
