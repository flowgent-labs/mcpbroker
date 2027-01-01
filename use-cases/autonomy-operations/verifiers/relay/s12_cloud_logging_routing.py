from verifiers.context import BaseVerifier, Mcp


class E2ES12RelayCloudLoggingRoutingVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.forwarding(context)
