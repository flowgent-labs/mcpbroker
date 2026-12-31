from verifiers.context import BaseVerifier, Mcp


class E2ES08RelaySonarqubeRoutingVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.forwarding(context, "k8s-basic-diagnosis-mcp")
