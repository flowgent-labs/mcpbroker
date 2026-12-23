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


def diagnostic_queries(context):
    bq = {"project_id": "xxx-12345-platdev", "dataset": "etl_dev", "table_name": "events"}
    pg = {
        "project_id": "xxx-12345-platdev", "instance_name": "etl-pg-dev-01",
        "database": "etl_dev", "table_schema": "public", "table_name": "events",
    }
    for tool, arguments in [
        ("gcp_bq_select_ddl", bq),
        ("gcp_bq_select_group", {**bq, "limit": 3}),
        ("gcp_bq_select_group_platdev", {"table_name": "events"}),
        ("gcp_bq_select_top_platdev", {"table_name": "events"}),
        ("gcp_pg_select_columns", pg),
        ("gcp_pg_select_group", {**pg, "limit": 3}),
        ("gcp_pg_select_group_platdev", {"table_schema": "public", "table_name": "events"}),
        ("gcp_pg_select_top_platdev", {"table_schema": "public", "table_name": "events"}),
    ]:
        assert call(context.broker, tool, arguments) == [{"diagnostic": "fixture"}], tool

    for tool, arguments, message in [
        ("gcp_bq_select_group", {**bq, "table_name": "bad'identifier"}, "invalid arguments"),
        ("gcp_pg_select_columns", {**pg, "instance_name": "etl-pg-uat-01"}, "no BigQuery connection"),
    ]:
        reply = rpc(context.broker, "tools/call", {"name": tool, "arguments": arguments})
        if "error" in reply:
            assert message in reply["error"]["message"], reply
        else:
            result = reply["result"]
            assert result["isError"] and message in result["content"][0]["text"], result


def storage_objects(context):
    from urllib.request import urlopen
    from verify import http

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
