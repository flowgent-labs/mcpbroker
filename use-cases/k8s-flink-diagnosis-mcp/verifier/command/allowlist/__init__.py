from verify import command


def denied(context):
    for name, args in [
        ("bash", ["-c", "printf denied"]),
        ("kubectl", ["--namespace=other", "describe", "flinkdeployment/demo"]),
        ("kubectl", ["--namespace=flink", "describe", "flinkdeployment/--help"]),
        ("kubectl", ["--namespace=flink", "apply", "--filename=/fixtures/flink-deployment.yaml"]),
        ("kubectl_lifecycle_fixture", ["--namespace=flink", "delete", "--filename=/tmp/unapproved.yaml"]),
    ]:
        result = command(context.relay, name, args)
        assert result["error"]["data"]["reason"] == "permission_denied", (name, result)
