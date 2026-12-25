from util.verify import rpc
from util.context import BaseVerifier


class E2ES15PipelineInvalidTimeWindowVerifier(BaseVerifier):
    def execute(self, context):
        response = rpc(context.broker, "tools/call", {"name": "gcp_log_query", "arguments": {
            "start_time": "2026-12-21T00:00:00Z", "end_time": "2026-12-20T09:00:00Z",
        }})
        assert response["result"]["isError"] and "start_time must be before end_time" in response["result"]["content"][0]["text"], response
