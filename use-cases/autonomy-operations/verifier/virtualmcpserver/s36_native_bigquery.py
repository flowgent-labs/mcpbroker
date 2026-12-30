"""Exercise the BigQuery SDK against the standalone BigQuery v2 wire fixture."""

import json
import os
from pathlib import Path
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

from verifier.context import BaseVerifier, E2EImagesDefinitions, Mcp
from util.docker import Docker
from util.host import Host
from util.kubernetes import ScenarioRelease


class E2ES36NativeBigQueryVerifier(BaseVerifier):
    project = "fixture-project"
    job_path = "POST /bigquery/v2/projects/fixture-project/queries"
    page_path = "GET /bigquery/v2/projects/fixture-project/queries/"

    def deploy(self, context):
        self.binary = Path(os.getenv("MCP_BROKER_BINARY",
                                    context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        fixture = context.root / "deploy/mock-gcp-bigquery-service"
        image = E2EImagesDefinitions.reference("mock-gcp-bigquery-service")
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.namespace = f"mcpbroker-bq-{uuid4().hex[:10]}"
        self.release.open()
        if context.build_images:
            python_image = E2EImagesDefinitions.reference("python")
            Docker.run("build", "--pull=false", "--build-arg", f"PYTHON_IMAGE={python_image}",
                       "-t", image, fixture, timeout=context.timeout)
        self.release.upload_image(image, refresh=context.build_images)
        self.release.helm("upgrade", "--install", "mock-gcp-bigquery-service", str(fixture / "helm"),
                          "--set-string", f"image={image}", "--set", "pending=true", "--wait", "--timeout", "90s")
        self.warehouse = self.release.start_forward("service/mock-gcp-bigquery-service", 8080)

    def init(self, context):
        manifest = self.release.work / "bigquery.json"
        manifest.write_text(json.dumps({
            "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer",
            "metadata": {"name": "bigquery-native-e2e"},
            "spec": {
                "backends": {"auths": {"anonymous": {"mode": "anonymous"}},
                             "static_services": [{"name": "warehouse", "kind": "database",
                              "database": {"dialect": "bigquery", "database": self.project, "endpoint": self.warehouse}, "authRef": "anonymous"}]},
                "sqlAcls": [{"name": "readonly", "expr": "sql.verb == 'select'"}],
                "virtualTools": [{
                    "name": "bigquery_events",
                    "inputSchema": {"type": "object", "required": ["query"], "additionalProperties": False,
                                    "properties": {"query": {"type": "string"}}},
                    "pipeline": [
                        {"id": "rows", "kind": "sql", "spec": {
                            "backendRef": "warehouse", "sqlAclRef": "readonly", "query": "$input.query",
                            "timeout": "12s", "allowedTables": [f"{self.project}.e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events"],
                        }},
                        {"id": "done", "kind": "return", "spec": {"from": "$rows"}},
                    ],
                }],
            },
        }))
        broker_port = Host.available_port()
        config = self.release.work / "broker.json"
        config.write_text(json.dumps({"server": {"broker": {"bind": f"127.0.0.1:{broker_port}"}}}))
        log = self.release.stack.enter_context((self.release.work / "broker.log").open("w+"))
        try:
            self.release.stack.enter_context(Host.service(
                [self.binary, "-c", config, "broker", "--manifest", manifest],
                broker_port, cwd=self.release.work, log=log,
            ))
        except (AssertionError, TimeoutError) as error:
            log.seek(0)
            raise RuntimeError(f"BigQuery broker did not start: {log.read()}") from error
        self.broker = f"http://127.0.0.1:{broker_port}/mcp"

    def execute(self, context):
        try:
            self.step("Reject out-of-scope SQL before submitting a BigQuery job", self.reject_query)
            self.step("Read the pending job and all result pages with the BigQuery SDK", self.read_pages)
        finally:
            logs = self.release.cmd("logs", "deployment/mock-gcp-bigquery-service")
            (context.evidence / "bigquery-http.log").write_text(logs)

    def job_requests(self):
        logs = self.release.cmd("logs", "deployment/mock-gcp-bigquery-service")
        return [line for line in logs.splitlines() if self.job_path in line or self.page_path in line]

    def reject_query(self):
        assert set(item["name"] for item in Mcp.rpc(self.broker, "tools/list")["result"]["tools"]) == {"bigquery_events"}
        before = self.job_requests()
        query = f"SELECT id FROM `{self.project}.e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_private_events`"
        response = Mcp.rpc(self.broker, "tools/call", {"name": "bigquery_events", "arguments": {"query": query}})
        assert response["result"]["isError"] and "SQL ACL denied" in response["result"]["content"][0]["text"], response
        assert self.job_requests() == before

    def read_pages(self):
        query = f"SELECT id, status FROM `{self.project}.e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events` ORDER BY id"
        result = Mcp.call(self.broker, "bigquery_events", {"query": query})
        rows = [{"id": number, "status": "active" if number % 2 else "failed"} for number in range(1, 41)]
        assert result == {"rows": rows, "rowCount": 40}, result
        seen = self.job_requests()
        assert sum(self.job_path in line for line in seen) == 1, seen
        pages = [parse_qs(urlsplit(line.split('"', 2)[1].split()[1]).query, keep_blank_values=True)
                 for line in seen if self.page_path in line]
        assert any(page["maxResults"] == ["0"] and page.get("pageToken", [""]) == [""] for page in pages), seen
        assert any(any(page.get("pageToken", [])) for page in pages), seen

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
