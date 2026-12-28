from util.context import BaseVerifier, Mcp


class E2ES16PipelineGcpDiagnosticQueriesVerifier(BaseVerifier):
    def execute(self, context):
        bq = {"project_id": "xxx-12345-platdev", "dataset": "etl_dev", "location": "europe-west2", "table_name": "events"}
        pg = {
            "project_id": "xxx-12345-platdev",
            "connection": "projects/xxx-12345-platdev/locations/europe-west2/connections/etl-pg-dev-01",
            "table_schema": "public", "table_name": "events",
        }
        for tool, arguments in [
            ("gcp_bq_select_ddl", bq),
            ("gcp_bq_select_group", {**bq, "limit": 3}),
            ("gcp_bq_select_top", bq),
            ("gcp_pg_select_columns", pg),
            ("gcp_pg_select_group", {**pg, "limit": 3}),
            ("gcp_pg_select_top", pg),
        ]:
            server = "gcp-bq-query-mcp" if tool.startswith("gcp_bq_") else "gcp-pg-query-mcp"
            response = Mcp.call(context.mcp(server), tool, arguments)
            assert len(response) == 1 and response[0]["diagnostic"] == "fixture", (tool, response)
            if "_select_group" in tool:
                assert "SELECT `trace_id`, `version_id`, `business_date`," in response[0]["query"], response

        projection = {"columns": ["business_date", "trace_id"], "order_by": "trace_id", "order_direction": "asc"}
        for server, tool, target in [
            ("gcp-bq-query-mcp", "gcp_bq_select_group", bq),
            ("gcp-pg-query-mcp", "gcp_pg_select_group", pg),
        ]:
            result = Mcp.call(context.mcp(server), tool, {**target, **projection})[0]["query"]
            assert result.startswith("SELECT `business_date`, `trace_id`, row_count") or result.startswith(
                "SELECT `business_date`, `trace_id`, count(1) AS row_count"
            ), result
            columns = '"business_date", "trace_id"' if server == "gcp-pg-query-mcp" else "`business_date`, `trace_id`"
            assert f"GROUP BY {columns}" in result and "version_id" not in result, result
            assert "ORDER BY `trace_id` ASC" in result, result

        selected = {"columns": ["business_date"], "table_name": "events"}
        assert Mcp.call(context.mcp("gcp-bq-query-mcp"), "gcp_bq_select_top", {**bq, **selected})[0]["query"].startswith(
            "SELECT `business_date` FROM"
        )
        pg_top = Mcp.call(context.mcp("gcp-pg-query-mcp"), "gcp_pg_select_top", {**pg, **selected})[0]["query"]
        assert pg_top.startswith("SELECT `business_date` FROM") and 'SELECT "business_date" FROM' in pg_top, pg_top

        bq_site = {**bq, "project_id": "xxx-12345-platsit", "dataset": "etl_sit", "location": "US"}
        site_rows = Mcp.call(context.mcp("gcp-bq-query-mcp"), "gcp_bq_select_top", bq_site)
        assert site_rows[0]["project_id"] == bq_site["project_id"] and site_rows[0]["location"] == "US", site_rows
        assert "xxx-12345-platsit.etl_sit.events" in site_rows[0]["query"], site_rows

        pg_site = {**pg, "project_id": "xxx-12345-jobsit",
                   "connection": "projects/xxx-12345-jobsit/locations/us-west1/connections/jobs-pg-sit-01"}
        site_rows = Mcp.call(context.mcp("gcp-pg-query-mcp"), "gcp_pg_select_top", pg_site)
        assert site_rows[0]["project_id"] == pg_site["project_id"] and site_rows[0]["location"] == "us-west1", site_rows
        assert pg_site["connection"] in site_rows[0]["query"], site_rows

        for tool, arguments, message in [
            ("gcp_bq_select_group", {**bq, "table_name": "bad'identifier"}, "invalid arguments"),
            ("gcp_bq_select_group", {**bq, "columns": ["not_configured"]}, "invalid arguments"),
            ("gcp_pg_select_group", {**pg, "columns": ["trace_id"], "order_by": "version_id"}, "order_by must be included in columns"),
            ("gcp_pg_select_columns", {**pg, "connection": pg["connection"] + "-unknown"}, "invalid arguments"),
        ]:
            server = "gcp-bq-query-mcp" if tool.startswith("gcp_bq_") else "gcp-pg-query-mcp"
            reply = Mcp.rpc(context.mcp(server), "tools/call", {"name": tool, "arguments": arguments})
            if "error" in reply:
                assert message in reply["error"]["message"], reply
            else:
                result = reply["result"]
                assert result["isError"] and message in result["content"][0]["text"], result
