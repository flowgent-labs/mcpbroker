from util.verify import call, protocol
from util.context import BaseVerifier


class E2ES24ClickhouseSettlementJobVerifier(BaseVerifier):
    def execute(self, context):
        protocol(context)
        result = call(context.broker, "clickhouse_etl_job_runs_recent", {"limit": 2})
        assert result == {"rows": [{"job_name": "settlement", "status": "failed"}]}, result
