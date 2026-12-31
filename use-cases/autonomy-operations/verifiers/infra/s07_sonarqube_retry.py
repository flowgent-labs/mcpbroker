from verifiers.context import BaseVerifier, Mcp


class E2ES07PipelineHttpRetryVerifier(BaseVerifier):
    def execute(self, context):
        from uuid import uuid4

        project = "retry-project"
        result = Mcp.call(context.broker, "get_newcode_issues", {
            "projectKey": project, "branch": "main", "pullRequest": "1",
            "component": f"src/{uuid4()}.java",
        })
        assert result["project"] == project and result["summary"]["sonarIssues"]["total"] == 2, result
        reply = Mcp.rpc(context.broker, "tools/call", {
            "name": "get_overall_issues",
            "arguments": {"projectKey": project, "branch": "main", "component": "qa:src/Main.java"},
        })["result"]
        assert reply["isError"] and "component must belong to the selected project" in reply["content"][0]["text"], reply
