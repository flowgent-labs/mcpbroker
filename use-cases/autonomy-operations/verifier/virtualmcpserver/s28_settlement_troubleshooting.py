import json
from verifier.context import BaseVerifier, Mcp


class E2ES28SettlementTroubleshootingVerifier(BaseVerifier):
    def execute(self, context):
        job = Mcp.call(context.mcp("clickhouse-query-mcp"), "clickhouse_select_top_platdev", {"table_name": "e2e_autonomy_operations_clickhouse_api_job_runs", "limit": 2})
        assert [(row["job_name"], row["status"]) for row in job["rows"]] == [("settlement", "failed")], job

        account = "mcp-reader@xxx-12345-platsit.iam.gserviceaccount.com"
        logs = Mcp.call(context.mcp("gcp-logging-mcp"), "gcp_log_query", {
            "project_id": "xxx-12345-platsit", "account": account, "cluster_name": "xxxplat",
            "namespace": "xxx-backend", "limit": 100,
        })
        records = json.loads(context.artifact_path(logs["artifact"]).read_text())
        assert logs["exit_code"] == 0 and records[0]["severity"] == "ERROR", logs
        assert records[0]["project_id"] == "xxx-12345-platsit", records
        assert records[0]["account"] == account, records
        assert 'cluster_name = "xxxplat"' in records[0]["filter"], records
        assert 'namespace_name = "xxx-backend"' in records[0]["filter"], records
