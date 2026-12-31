from verifiers.context import BaseVerifier, Mcp


class E2ES19RelayFlinkRoutingVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.forwarding(context)
