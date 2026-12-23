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


def dynamic_lifecycle(context):
    from base64 import b64encode
    from verify import command, rpc

    manifest = """apiVersion: flink.apache.org/v1beta1
kind: FlinkDeployment
metadata:
  name: streamed
  namespace: flink
spec:
  flinkVersion: v1_20
  job:
    jarURI: local:///opt/flink/usrlib/fixture.jar
"""

    def encode(value):
        return b64encode(value.encode()).decode("ascii")

    def apply_input(encoded):
        return {"name": "k8s_flink_deployment_apply", "arguments": {"manifest_stdin_base64": encoded}}

    for invalid in (
        "AAAA=AAA",
        encode(manifest + "\n---\n" + manifest),
        encode(manifest.replace("kind: FlinkDeployment", "kind: ConfigMap")),
        encode(manifest.replace("namespace: flink", "namespace: other")),
        encode(manifest + "  extra: " + "x" * 65536),
    ):
        response = rpc(context.broker, "tools/call", apply_input(invalid))
        assert "error" in response or response["result"]["isError"], response

    rejected = command(
        context.relay,
        "kubectl_lifecycle_fixture",
        ["--namespace=flink", "--request-timeout=25s", "apply", "-f", "-"],
        stdin_base64=encode(manifest.replace("kind: FlinkDeployment", "kind: ConfigMap")),
    )["error"]
    assert rejected["data"]["reason"] == "permission_denied", rejected

    request = apply_input(encode(manifest))
    result = call(context.broker, request["name"], request["arguments"])
    assert result["stdout"].strip() == "flinkdeployment/streamed configured", result
    try:
        status = call(context.broker, "k8s_flink_describe_deployment", {"name": "streamed"})
        assert "Status: RUNNING" in status["stdout"], status
    finally:
        result = call(context.broker, "k8s_flink_deployment_delete", {"name": "streamed"})
        assert "deleted" in result["stdout"], result
