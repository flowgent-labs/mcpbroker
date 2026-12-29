from verifier.context import BaseVerifier, Http


class E2ES05OidcUpstreamVerifier(BaseVerifier):
    def execute(self, context):
        from verifier.context import Mcp

        Http.request(context.upstream + "/api/issues/search", expected=401)
        result = Mcp.call(context.broker, "get_overall_issues", {"projectKey": "demo", "branch": "main"})
        assert result["project"] == "demo" and len(result["issues"]) == 2, result
