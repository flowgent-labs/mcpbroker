from util.context import BaseVerifier, Mcp


class E2ES24ClickhouseSettlementJobVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
        for tool, arguments in (
            ("clickhouse_select_columns", {"database": "etl_uat", "table_name": "job_runs"}),
            ("clickhouse_select_columns", {"database": "etl_dev", "table_name": "job_runs"}),
        ):
            result = Mcp.call(context.broker, tool, arguments)
            assert [column["name"] for column in result["rows"]] == ["job_name", "status", "started_at"], result

        for tool, arguments in (
            ("clickhouse_select_group", {"database": "etl_uat", "table_name": "job_runs", "order_direction": "asc"}),
            ("clickhouse_select_group", {"database": "etl_dev", "table_name": "job_runs"}),
        ):
            result = Mcp.call(context.broker, tool, {"columns": ["status"], "limit": 2, **arguments})
            assert result == {"rows": [{"status": "failed", "row_count": 1}]}, result

        result = Mcp.call(context.broker, "clickhouse_select_top", {
            "database": "etl_uat", "table_name": "job_runs", "columns": ["status", "job_name"],
            "order_by": "job_name", "order_direction": "asc", "limit": 2,
        })
        assert result == {"rows": [{"status": "failed", "job_name": "settlement"}]}, result

        result = Mcp.call(context.broker, "clickhouse_select_top", {"database": "etl_dev", "table_name": "job_runs", "limit": 2})
        assert result == {"rows": [{"job_name": "settlement", "status": "failed", "started_at": "2026-12-25 10:00:00"}]}, result
