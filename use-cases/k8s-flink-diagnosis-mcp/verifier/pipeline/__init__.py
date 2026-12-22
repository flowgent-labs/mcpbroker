from verify import call


def lifecycle(context):
    result = call(context.broker, "k8s_flink_apply_deployment")
    assert "configured" in result["stdout"], result
    try:
        status = call(context.broker, "k8s_flink_describe_deployment", {"name": "demo"})
        assert "Status: RUNNING" in status["stdout"], status
        logs = call(context.broker, "k8s_flink_operator_logs")
        assert "reconciliation complete" in logs["stdout"], logs
        events = call(context.broker, "k8s_flink_events", {"name": "demo"})
        assert "FixtureRestart" in events["stdout"], events
    finally:
        result = call(context.broker, "k8s_flink_delete_deployment")
        assert "deleted" in result["stdout"], result
    status = call(context.broker, "k8s_flink_describe_deployment", {"name": "demo"})
    assert "Status: ABSENT" in status["stdout"], status
