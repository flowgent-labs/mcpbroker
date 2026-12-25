from util.context import BaseVerifier, Mcp


class E2ES25KubernetesPaymentsWorkloadVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
        result = Mcp.call(context.broker, "k8s_basic_deployment_list")
        assert result["exit_code"] == 0 and "payments-api 3/3" in result["stdout"], result
