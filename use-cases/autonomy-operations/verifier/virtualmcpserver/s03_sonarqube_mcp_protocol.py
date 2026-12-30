from verifier.context import BaseVerifier, Mcp


class E2ES03SonarqubeInitializeListVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
