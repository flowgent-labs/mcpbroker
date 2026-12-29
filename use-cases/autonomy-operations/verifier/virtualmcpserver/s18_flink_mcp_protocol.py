from verifier.context import BaseVerifier, Mcp


class E2ES18FlinkInitializeListVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
