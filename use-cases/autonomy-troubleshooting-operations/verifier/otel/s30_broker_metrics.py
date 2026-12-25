"""Verify the broker's management port and Prometheus counters over HTTP."""

from concurrent.futures import ThreadPoolExecutor
from time import sleep

from util.verify import http, rpc, wait
from util.context import BaseVerifier
from util.prometheus import Prometheus


class E2ES30BrokerMetricsVerifier(BaseVerifier):
    def execute(self, context):
        management = f"http://{context.server}:9090"
        wait(management + "/readyz")
        assert http(management + "/healthz") == "ok"
        before = self.metrics(management)

        assert rpc(context.broker, "ping")["result"] == {}
        http(context.broker, b"{", expected=400)
        assert self.metrics(management)["mcp_broker_http_errors_total"] == before["mcp_broker_http_errors_total"]

        with ThreadPoolExecutor(max_workers=1) as executor:
            request = executor.submit(rpc, context.broker, "tools/call", {"name": "SlowResponse"}, expected=504)
            seen_in_flight = False
            while not request.done():
                seen_in_flight |= self.metrics(management)["mcp_broker_http_in_flight"] > 0
                sleep(0.05)
            assert request.result()["error"]["message"] == "MCP request timed out"
        assert seen_in_flight, "The metrics endpoint never observed the running tool call"

        after = self.metrics(management)
        assert after["mcp_broker_http_requests_total"] - before["mcp_broker_http_requests_total"] >= 3, after
        assert after["mcp_broker_http_errors_total"] - before["mcp_broker_http_errors_total"] == 1, after
        assert after["mcp_broker_http_in_flight"] == 0, after
        assert after['mcp_broker_tool_calls_total{outcome="error"}'] - before['mcp_broker_tool_calls_total{outcome="error"}'] == 1, after
        assert after["mcp_broker_tool_call_duration_seconds_count"] - before["mcp_broker_tool_call_duration_seconds_count"] == 1, after

    @staticmethod
    def metrics(management):
        return Prometheus.exposition(http(management + "/metrics"))
