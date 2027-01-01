from verifiers.context import BaseVerifier, Mcp


class E2ES15PipelineInvalidTimeWindowVerifier(BaseVerifier):
    def execute(self, context):
        response = Mcp.rpc(context.broker, "tools/call", {"name": "gcp_log_query", "arguments": {
            "project_id": "xxx-12345-platdev", "account": "mcp-reader@xxx-12345-platdev.iam.gserviceaccount.com",
            "start_time": "2026-12-21T00:00:00Z", "end_time": "2026-12-20T09:00:00Z",
        }})
        assert response["result"]["isError"] and "start_time must be before end_time" in response["result"]["content"][0]["text"], response
