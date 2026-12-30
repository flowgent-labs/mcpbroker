from urllib.request import urlopen

from verifier.context import BaseVerifier, Http, Mcp


class E2ES17PipelineGcsSignedArtifactsVerifier(BaseVerifier):
    def execute(self, context):
        targets = [{
            "project_id": f"xxx-12345-plat{stage}",
            "account": f"mcp-reader@xxx-12345-plat{stage}.iam.gserviceaccount.com",
            "bucket": f"xxx-etl-{stage}",
        } for stage in ("sit", "dev")]
        for target in targets:
            preview = Mcp.call(context.broker, "gcp_gs_cat", {**target, "objectPath": "jobs/deployed.json"})
            assert preview == {"status": "fixture"}, preview
            result = Mcp.call(context.broker, "gcp_gs_download", {**target, "objectPath": "jobs/flink job.jar"})
            assert result["stream"] == "stdout" and result["size_bytes"] == 11, result
            for _ in range(2):
                with urlopen(result["url"], timeout=10) as response:
                    assert response.headers.get_content_type() == "application/octet-stream"
                    assert response.headers["X-Content-Type-Options"] == "nosniff"
                    assert response.read() == b"PK\x00\xfffixture"
            Http.request(result["url"] + "invalid", expected=404)
        for missing in ("account", "project_id"):
            arguments = {key: value for key, value in targets[0].items() if key != missing}
            error = Mcp.rpc(context.broker, "tools/call", {
                "name": "gcp_gs_cat", "arguments": {**arguments, "objectPath": "jobs/deployed.json"},
            })["error"]
            assert error["code"] == -32602 and missing in error["message"], error
        for filename, reason in (("oversized.bin", "artifact_too_large"), ("incomplete.bin", "execution_failed")):
            result = Mcp.rpc(context.broker, "tools/call", {
                "name": "gcp_gs_download",
                "arguments": {**targets[0], "objectPath": "jobs/" + filename},
            })["result"]
            detail = result["content"][0]["text"]
            assert result["isError"] and reason in detail and "?artifact=" not in detail, result
        result = Mcp.rpc(context.broker, "tools/call", {
            "name": "gcp_gs_cat",
            "arguments": {**targets[0], "objectPath": "jobs/large.txt"},
        })["result"]
        assert result["isError"] and "exceeds 64 KiB" in result["content"][0]["text"], result
