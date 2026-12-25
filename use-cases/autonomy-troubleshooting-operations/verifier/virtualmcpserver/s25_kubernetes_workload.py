from util.verify import call, protocol
from util.context import BaseVerifier


class E2ES25KubernetesPaymentsWorkloadVerifier(BaseVerifier):
    def execute(self, context):
        protocol(context)
        result = call(context.broker, "k8s_basic_deployment_list")
        assert result["exit_code"] == 0 and "payments-api 3/3" in result["stdout"], result
