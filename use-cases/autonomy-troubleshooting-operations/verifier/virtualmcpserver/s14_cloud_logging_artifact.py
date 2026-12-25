import json
from util.artifact import artifact_path
from util.verify import call
from util.context import BaseVerifier


class E2ES14PipelineCommandArtifactVerifier(BaseVerifier):
    def execute(self, context):
        result = call(context.broker, "gcp_log_query", {"end_time": "2026-12-20T09:00:00Z", "limit": 100})
        assert result["exit_code"] == 0, result
        artifact = result["artifact"]
        path = artifact_path(context.workspace, artifact)
        assert artifact["line_count"] == 1 and artifact["size_bytes"] == path.stat().st_size, artifact
        output = json.loads(path.read_text())
        assert output[0]["message"] == "fixture log" and 'timestamp < "2026-12-20T09:00:00Z"' in output[0]["filter"], output
