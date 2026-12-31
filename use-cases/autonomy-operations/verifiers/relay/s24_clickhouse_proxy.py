from verifiers.context import BaseVerifier, Mcp


class E2ES24ClickhouseSettlementJobVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
        for environment in ("platdev", "platsit", "platuat"):
            result = Mcp.call(context.broker, f"clickhouse_select_columns_{environment}", {"table_name": "e2e_autonomy_operations_clickhouse_api_job_runs"})
            assert [column["name"] for column in result["rows"]] == ["job_name", "status", "started_at", "version_id"], result

        for tool, arguments in (
            ("clickhouse_select_group_platuat", {"table_name": "e2e_autonomy_operations_clickhouse_api_job_runs", "order_direction": "asc"}),
            ("clickhouse_select_group_platdev", {"table_name": "e2e_autonomy_operations_clickhouse_api_job_runs"}),
        ):
            result = Mcp.call(context.broker, tool, {"columns": ["status", "version_id"], "limit": 2, **arguments})
            assert result == {"rows": [{"status": "failed", "version_id": 7, "row_count": 1}]}, result

        result = Mcp.call(context.broker, "clickhouse_select_top_platuat", {
            "database": "e2e_autonomy_operations_clickhouse_api_uat", "table_name": "e2e_autonomy_operations_clickhouse_api_job_runs", "columns": ["status", "job_name"],
            "filter": {"status": "failed", "version_id": {"gte": 1, "lte": 7}},
            "order_columns": ["version_id"], "order_direction": "asc", "limit": 500,
        })
        assert result == {"rows": [{"status": "failed", "job_name": "settlement"}]}, result

        result = Mcp.call(context.broker, "clickhouse_select_top_platdev", {"table_name": "e2e_autonomy_operations_clickhouse_api_job_runs", "limit": 2})
        assert result == {"rows": [{"job_name": "settlement", "status": "failed", "started_at": "2026-12-25 10:00:00"}]}, result
        result = Mcp.call(context.broker, "clickhouse_select_top_platsit", {"table_name": "e2e_autonomy_operations_clickhouse_api_job_runs", "limit": 2})
        assert result["rows"][0]["job_name"] == "settlement-sit", result
