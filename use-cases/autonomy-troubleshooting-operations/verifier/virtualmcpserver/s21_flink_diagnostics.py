from util.flink import FlinkVerifier
from util.verify import call


class E2ES21PipelineLifecycleDiagnosticsVerifier(FlinkVerifier):
    def execute(self, context):
        manifest = (context.root / "deploy/mcpbroker-relay-server/config/flink-deployment.yaml").read_text()
        apply = self.apply_input(manifest)
        result = call(context.broker, apply["name"], apply["arguments"])
        assert "configured" in result["stdout"], result
        try:
            status = call(context.broker, "k8s_flink_deployment_describe", {"name": "demo"})
            assert "Status: RUNNING" in status["stdout"], status
            logs = call(context.broker, "k8s_flink_deployment_logs")
            assert "reconciliation complete" in logs["stdout"], logs
            events = call(context.mcp("k8s-basic-diagnosis-mcp"), "k8s_basic_event_list", {"namespace": "flink"})
            assert "FixtureRestart" in events["stdout"], events
        finally:
            result = call(context.broker, "k8s_flink_deployment_delete", {"name": "demo"})
            assert "deleted" in result["stdout"], result
        assert call(context.broker, "k8s_flink_deployment_list") == []
