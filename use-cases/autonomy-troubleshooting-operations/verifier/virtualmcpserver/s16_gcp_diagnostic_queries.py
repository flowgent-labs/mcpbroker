from util.verify import call, rpc
from util.context import BaseVerifier


class E2ES16PipelineGcpDiagnosticQueriesVerifier(BaseVerifier):
    def execute(self, context):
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
            server = "gcp-bq-query-mcp" if tool.startswith("gcp_bq_") else "gcp-pg-query-mcp"
            response = call(context.mcp(server), tool, arguments)
            assert len(response) == 1 and response[0]["diagnostic"] == "fixture", (tool, response)
            if "_select_group" in tool:
                assert "SELECT `trace_id`, `version_id`, `business_date`," in response[0]["query"], response

        projection = {"columns": ["business_date", "trace_id"], "order_by": "trace_id", "order_direction": "asc"}
        for server, tool, target in [
            ("gcp-bq-query-mcp", "gcp_bq_select_group", bq),
            ("gcp-pg-query-mcp", "gcp_pg_select_group", pg),
        ]:
            result = call(context.mcp(server), tool, {**target, **projection})[0]["query"]
            assert result.startswith("SELECT `business_date`, `trace_id`, row_count") or result.startswith(
                "SELECT `business_date`, `trace_id`, count(1) AS row_count"
            ), result
            columns = '"business_date", "trace_id"' if server == "gcp-pg-query-mcp" else "`business_date`, `trace_id`"
            assert f"GROUP BY {columns}" in result and "version_id" not in result, result
            assert "ORDER BY `trace_id` ASC" in result, result

        selected = {"columns": ["business_date"], "table_name": "events"}
        assert call(context.mcp("gcp-bq-query-mcp"), "gcp_bq_select_top_platdev", selected)[0]["query"].startswith(
            "SELECT `business_date` FROM"
        )
        pg_top = call(context.mcp("gcp-pg-query-mcp"), "gcp_pg_select_top_platdev", {**selected, "table_schema": "public"})[0]["query"]
        assert pg_top.startswith("SELECT `business_date` FROM") and 'SELECT "business_date" FROM' in pg_top, pg_top

        for tool, arguments, message in [
            ("gcp_bq_select_group", {**bq, "table_name": "bad'identifier"}, "invalid arguments"),
            ("gcp_bq_select_group", {**bq, "columns": ["not_configured"]}, "invalid arguments"),
            ("gcp_pg_select_group", {**pg, "columns": ["trace_id"], "order_by": "version_id"}, "order_by must be included in columns"),
            ("gcp_pg_select_columns", {**pg, "instance_name": "etl-pg-uat-01"}, "no BigQuery connection"),
        ]:
            server = "gcp-bq-query-mcp" if tool.startswith("gcp_bq_") else "gcp-pg-query-mcp"
            reply = rpc(context.mcp(server), "tools/call", {"name": tool, "arguments": arguments})
            if "error" in reply:
                assert message in reply["error"]["message"], reply
            else:
                result = reply["result"]
                assert result["isError"] and message in result["content"][0]["text"], result
