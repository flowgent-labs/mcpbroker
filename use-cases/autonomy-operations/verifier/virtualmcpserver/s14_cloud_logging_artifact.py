import json
from util.context import BaseVerifier, Mcp


class E2ES14PipelineCommandArtifactVerifier(BaseVerifier):
    def execute(self, context):
        result = Mcp.call(context.broker, "gcp_log_query", {"project_id": "xxx-12345-platdev", "end_time": "2026-12-20T09:00:00Z", "limit": 100})
        assert result["exit_code"] == 0, result
        artifact = result["artifact"]
        path = context.artifact_path(artifact)
        assert artifact["line_count"] == 1 and artifact["size_bytes"] == path.stat().st_size, artifact
        output = json.loads(path.read_text())
        assert output[0]["project_id"] == "xxx-12345-platdev", output
        assert output[0]["message"] == "fixture log" and 'timestamp < "2026-12-20T09:00:00Z"' in output[0]["filter"], output
