from util.verify import command
from util.context import BaseVerifier


class E2ES20CommandAllowlistWriteDeniedVerifier(BaseVerifier):
    def execute(self, context):
        for name, args in [
            ("bash", ["-c", "printf denied"]),
            ("kubectl", ["--namespace=other", "describe", "flinkdeployment/demo"]),
            ("kubectl", ["--namespace=flink", "describe", "flinkdeployment/--help"]),
            ("kubectl", ["--namespace=flink", "apply", "--filename=/config/flink-deployment.yaml"]),
        ]:
            result = command(context.relay, name, args)
            assert result["error"]["data"]["reason"] == "permission_denied", (name, result)
        result = command(context.relay, "kubectl_flink", ["--namespace=flink", "delete", "--filename=/tmp/unapproved.yaml"],
                         backend="flink-lifecycle")
        assert result["error"]["data"]["reason"] == "permission_denied", result
