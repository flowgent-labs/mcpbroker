from urllib.request import urlopen

from util.verify import call, http, rpc
from util.context import BaseVerifier


class E2ES17PipelineGcsSignedArtifactsVerifier(BaseVerifier):
    def execute(self, context):
        for tool, args in [
            ("gcp_gs_cat", {"uri": "gs://fixture-bucket/jobs/deployed.json"}),
            ("gcp_gs_cat_etl_platdev", {"object": "jobs/deployed.json"}),
        ]:
            assert call(context.broker, tool, args) == {"status": "fixture"}, tool
        for tool, args in [
            ("gcp_gs_download", {"uri": "gs://fixture-bucket/jobs/flink job.jar"}),
            ("gcp_gs_download_etl_platdev", {"object": "jobs/flink job.jar"}),
        ]:
            result = call(context.broker, tool, args)
            assert result["stream"] == "stdout" and result["size_bytes"] == 11, result
            for _ in range(2):
                with urlopen(result["url"], timeout=10) as response:
                    assert response.read() == b"PK\x00\xfffixture"
            http(result["url"] + "invalid", expected=404)
        for filename, reason in (("oversized.bin", "artifact_too_large"), ("incomplete.bin", "execution_failed")):
            result = rpc(context.broker, "tools/call", {
                "name": "gcp_gs_download", "arguments": {"uri": "gs://fixture-bucket/jobs/" + filename},
            })["result"]
            detail = result["content"][0]["text"]
            assert result["isError"] and reason in detail and "?artifact=" not in detail, result
        result = rpc(context.broker, "tools/call", {
            "name": "gcp_gs_cat", "arguments": {"uri": "gs://fixture-bucket/jobs/large.txt"},
        })["result"]
        assert result["isError"] and "exceeds 64 KiB" in result["content"][0]["text"], result
