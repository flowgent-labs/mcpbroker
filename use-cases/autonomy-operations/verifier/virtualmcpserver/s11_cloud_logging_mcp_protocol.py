from verifier.context import BaseVerifier, Mcp


class E2ES11CloudLoggingInitializeListVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
