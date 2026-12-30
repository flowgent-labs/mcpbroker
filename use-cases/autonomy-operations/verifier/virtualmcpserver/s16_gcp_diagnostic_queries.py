from verifier.context import BaseVerifier, Mcp


class E2ES16PipelineGcpDiagnosticQueriesVerifier(BaseVerifier):
    @staticmethod
    def identity(stage):
        project = f"xxx-12345-{stage}"
        return {"project_id": project, "account": f"mcp-reader@{project}.iam.gserviceaccount.com"}

    def execute(self, context):
        identity = self.identity("platdev")
        bq = {**identity, "dataset": "e2e_autonomy_operations_gcp_diagnostics_dev", "location": "europe-west2",
              "table_name": "e2e_autonomy_operations_gcp_diagnostics_events"}
        pg = {
            **identity,
            "connection": "projects/xxx-12345-platdev/locations/europe-west2/connections/etl-pg-dev-01",
            "table_schema": "public", "table_name": "e2e_autonomy_operations_gcp_diagnostics_events",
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
            assert response[0]["project_id"] == arguments["project_id"] and response[0]["account"] == arguments["account"], response
            assert f'LIMIT {arguments.get("limit", 100)}' in response[0]["query"], response
            if "_select_group" in tool:
                assert "SELECT `trace_id`, `version_id`, `business_date`," in response[0]["query"], response

        projection = {"columns": ["business_date", "version_id"], "order_columns": ["version_id"], "order_direction": "asc"}
        for server, tool, target in [
            ("gcp-bq-query-mcp", "gcp_bq_select_group", bq),
            ("gcp-pg-query-mcp", "gcp_pg_select_group", pg),
        ]:
            result = Mcp.call(context.mcp(server), tool, {**target, **projection})[0]["query"]
            assert result.startswith("SELECT `business_date`, `version_id`, row_count") or result.startswith(
                "SELECT `business_date`, `version_id`, count(1) AS row_count"
            ), result
            columns = '"business_date", "version_id"' if server == "gcp-pg-query-mcp" else "`business_date`, `version_id`"
            assert f"GROUP BY {columns}" in result and "trace_id" not in result, result
            assert "ORDER BY `version_id` ASC" in result, result

        selected = {"columns": ["business_date"], "filter": {"name": "O'Reilly", "closed_at": None,
                                                             "version_id": {"gte": 2, "lt": 30}}, "limit": 500}
        bq_top = Mcp.call(context.mcp("gcp-bq-query-mcp"), "gcp_bq_select_top", {**bq, **selected})[0]["query"]
        assert bq_top.startswith("SELECT `business_date` FROM"), bq_top
        assert 'CAST(`name` AS STRING) = "O\'Reilly"' in bq_top and "`closed_at` IS NULL" in bq_top, bq_top
        assert "`version_id` >= 2 AND `version_id` < 30" in bq_top, bq_top
        assert bq_top.endswith("ORDER BY `version_id` DESC LIMIT 500"), bq_top
        pg_top = Mcp.call(context.mcp("gcp-pg-query-mcp"), "gcp_pg_select_top", {**pg, **selected})[0]["query"]
        assert pg_top.startswith("SELECT `business_date` FROM") and 'SELECT "business_date", "version_id" FROM' in pg_top, pg_top
        assert "decode('TydSZWlsbHk=', 'base64')" in pg_top and '"closed_at" IS NULL' in pg_top, pg_top
        assert '"version_id" >= 2 AND "version_id" < 30' in pg_top, pg_top
        assert 'ORDER BY "version_id" DESC LIMIT 500' in pg_top and pg_top.endswith("ORDER BY `version_id` DESC"), pg_top

        bq_site = {**bq, **self.identity("platsit"), "dataset": "e2e_autonomy_operations_gcp_diagnostics_sit", "location": "US"}
        site_rows = Mcp.call(context.mcp("gcp-bq-query-mcp"), "gcp_bq_select_top", bq_site)
        assert site_rows[0]["project_id"] == bq_site["project_id"] and site_rows[0]["location"] == "US", site_rows
        assert site_rows[0]["account"] == bq_site["account"], site_rows
        assert "xxx-12345-platsit.e2e_autonomy_operations_gcp_diagnostics_sit.e2e_autonomy_operations_gcp_diagnostics_events" in site_rows[0]["query"], site_rows

        pg_site = {**pg, **self.identity("jobsit"),
                   "connection": "projects/xxx-12345-jobsit/locations/us-west1/connections/jobs-pg-sit-01"}
        site_rows = Mcp.call(context.mcp("gcp-pg-query-mcp"), "gcp_pg_select_top", pg_site)
        assert site_rows[0]["project_id"] == pg_site["project_id"] and site_rows[0]["location"] == "us-west1", site_rows
        assert site_rows[0]["account"] == pg_site["account"], site_rows
        assert pg_site["connection"] in site_rows[0]["query"], site_rows

        for tool, arguments, message in [
            ("gcp_bq_select_top", {key: value for key, value in bq.items() if key != "account"}, "invalid arguments"),
            ("gcp_pg_select_top", {**pg, "account": "unapproved@example.com"}, "invalid arguments"),
            ("gcp_bq_select_group", {**bq, "table_name": "bad'identifier"}, "invalid arguments"),
            ("gcp_bq_select_group", {**bq, "columns": ["not_configured"]}, "invalid arguments"),
            ("gcp_pg_select_group", {**pg, "columns": ["trace_id"]}, "order_columns must be included in columns"),
            ("gcp_pg_select_top", {**pg, "limit": 501}, "invalid arguments"),
            ("gcp_bq_select_top", {**bq, "filter": {"bad'identifier": "value"}}, "invalid arguments"),
            ("gcp_bq_select_top", {**bq, "filter": {"version_id": {"sql": "> 0"}}}, "invalid arguments"),
            ("gcp_pg_select_columns", {**pg, "connection": pg["connection"] + "-unknown"}, "invalid arguments"),
        ]:
            server = "gcp-bq-query-mcp" if tool.startswith("gcp_bq_") else "gcp-pg-query-mcp"
            reply = Mcp.rpc(context.mcp(server), "tools/call", {"name": tool, "arguments": arguments})
            if "error" in reply:
                assert message in reply["error"]["message"], reply
            else:
                result = reply["result"]
                assert result["isError"] and message in result["content"][0]["text"], result
