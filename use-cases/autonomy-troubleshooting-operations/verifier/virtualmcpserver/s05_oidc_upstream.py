from util.verify import http
from util.context import BaseVerifier


class E2ES05OidcUpstreamVerifier(BaseVerifier):
    def execute(self, context):
        from util.verify import call

        http(context.upstream + "/api/issues/search", expected=401)
        result = call(context.broker, "get_overall_issues", {"projectKey": "demo", "branch": "main"})
        assert result["project"] == "demo" and len(result["issues"]) == 2, result
