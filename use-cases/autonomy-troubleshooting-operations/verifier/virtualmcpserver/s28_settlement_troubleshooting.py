import json
from util.context import BaseVerifier, Mcp


class E2ES28SettlementTroubleshootingVerifier(BaseVerifier):
    def execute(self, context):
        job = Mcp.call(context.mcp("clickhouse-proxy-mcp"), "clickhouse_select_top_platdev", {"limit": 2})
        assert [(row["job_name"], row["status"]) for row in job["rows"]] == [("settlement", "failed")], job

        workload = Mcp.call(context.mcp("k8s-basic-diagnosis-mcp"), "k8s_basic_deployment_list", {
            "namespace": "workloads",
        })
        assert workload["exit_code"] == 0 and "payments-api 3/3" in workload["stdout"], workload

        logs = Mcp.call(context.mcp("gcp-logging-mcp"), "gcp_log_query", {"namespace": "xxx-backend", "limit": 100})
        records = json.loads(context.artifact_path(logs["artifact"]).read_text())
        assert logs["exit_code"] == 0 and records[0]["severity"] == "ERROR", logs
        assert 'namespace_name = "xxx-backend"' in records[0]["filter"], records
