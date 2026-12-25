import json
from util.artifact import artifact_path
from util.verify import call
from util.context import BaseVerifier


class E2ES28SettlementTroubleshootingVerifier(BaseVerifier):
    def execute(self, context):
        job = call(context.mcp("clickhouse-proxy-mcp"), "clickhouse_etl_job_runs_recent", {"limit": 2})
        assert job["rows"] == [{"job_name": "settlement", "status": "failed"}], job

        workload = call(context.mcp("k8s-basic-diagnosis-mcp"), "k8s_basic_deployment_list", {
            "namespace": "workloads",
        })
        assert workload["exit_code"] == 0 and "payments-api 3/3" in workload["stdout"], workload

        logs = call(context.mcp("gcp-logging-mcp"), "gcp_log_query", {"namespace": "xxx-backend", "limit": 100})
        records = json.loads(artifact_path(context.workspace, logs["artifact"]).read_text())
        assert logs["exit_code"] == 0 and records[0]["severity"] == "ERROR", logs
        assert 'namespace_name = "xxx-backend"' in records[0]["filter"], records
