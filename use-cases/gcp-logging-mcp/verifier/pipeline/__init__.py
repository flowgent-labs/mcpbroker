import json

from verify import call, rpc


def query(context):
    result = call(context.broker, "gcp_log_query")
    assert result["exit_code"] == 0 and result["stderr"] == "", result
    artifact = result["artifact"]
    path = context.workspace / ".cache" / "artifacts" / artifact["vm_path"].rsplit("/", 1)[1]
    assert artifact["line_count"] == 1 and artifact["size_bytes"] == path.stat().st_size, artifact
    output = json.loads(path.read_text())
    assert output[0]["message"] == "fixture log" and 'timestamp < "2026-12-20T09:00:00Z"' in output[0]["filter"], output


def invalid_window(context):
    response = rpc(context.broker, "tools/call", {"name": "gcp_log_query", "arguments": {"start_time": "2026-12-21T00:00:00Z"}})
    assert response["result"]["isError"] and "start_time must be before end_time" in response["result"]["content"][0]["text"], response
