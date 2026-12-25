from util.verify import call
from util.context import BaseVerifier


class E2ES07PipelineHttpRetryVerifier(BaseVerifier):
    def execute(self, context):
        from uuid import uuid4

        project = f"retry-{uuid4()}"
        result = call(context.broker, "get_newcode_issues", {
            "projectKey": project, "branch": "main", "pullRequest": "1",
        })
        assert result["project"] == project and result["summary"]["sonarIssues"]["total"] == 2, result
