from urllib.request import urlopen

from util.context import BaseVerifier, Http, Mcp


class E2ES17PipelineGcsSignedArtifactsVerifier(BaseVerifier):
    def execute(self, context):
        for tool, args in [
            ("gcp_gs_cat", {"bucket": "fixture-bucket", "objectPath": "jobs/deployed.json"}),
            ("gcp_gs_cat", {"bucket": "xxx-etl-dev", "objectPath": "jobs/deployed.json"}),
        ]:
            assert Mcp.call(context.broker, tool, args) == {"status": "fixture"}, tool
        for tool, args in [
            ("gcp_gs_download", {"bucket": "fixture-bucket", "objectPath": "jobs/flink job.jar"}),
            ("gcp_gs_download", {"bucket": "xxx-etl-dev", "objectPath": "jobs/flink job.jar"}),
        ]:
            result = Mcp.call(context.broker, tool, args)
            assert result["stream"] == "stdout" and result["size_bytes"] == 11, result
            for _ in range(2):
                with urlopen(result["url"], timeout=10) as response:
                    assert response.headers.get_content_type() == "application/octet-stream"
                    assert response.headers["X-Content-Type-Options"] == "nosniff"
                    assert response.read() == b"PK\x00\xfffixture"
            Http.request(result["url"] + "invalid", expected=404)
        for filename, reason in (("oversized.bin", "artifact_too_large"), ("incomplete.bin", "execution_failed")):
            result = Mcp.rpc(context.broker, "tools/call", {
                "name": "gcp_gs_download",
                "arguments": {"bucket": "fixture-bucket", "objectPath": "jobs/" + filename},
            })["result"]
            detail = result["content"][0]["text"]
            assert result["isError"] and reason in detail and "?artifact=" not in detail, result
        result = Mcp.rpc(context.broker, "tools/call", {
            "name": "gcp_gs_cat",
            "arguments": {"bucket": "fixture-bucket", "objectPath": "jobs/large.txt"},
        })["result"]
        assert result["isError"] and "exceeds 64 KiB" in result["content"][0]["text"], result
