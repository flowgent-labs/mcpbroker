from util.verify import call
from util.context import BaseVerifier


class E2ES06PipelineAggregateVerifier(BaseVerifier):
    def execute(self, context):
        result = call(context.broker, "get_overall_issues", {"projectKey": "qa", "branch": "main"})
        assert result["project"] == "qa" and result["summary"]["sonarIssues"] == {"total": 2, "returned": 2}, result
        assert [(item["key"], item["codeSnippet"][0]["code"]) for item in result["issues"]] == [
            ("A", "line-A"), ("B", "line-B"),
        ], result
