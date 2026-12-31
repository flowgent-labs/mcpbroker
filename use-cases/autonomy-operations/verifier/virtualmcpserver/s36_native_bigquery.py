"""Exercise the BigQuery SDK against the standalone BigQuery v2 wire fixture."""

import json
import os
from time import monotonic, sleep
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

from verifier.context import BaseVerifier, E2EImagesDefinitions, Mcp
from util.docker import Docker
from util.managed_vms import ManagedVms
from util.kubernetes import ScenarioRelease


from util.backend_catalog import BackendCatalog


class E2ES36NativeBigQueryVerifier(BaseVerifier):
    project = "fixture-project"
    job_path = "POST /bigquery/v2/projects/fixture-project/queries"
    page_path = "GET /bigquery/v2/projects/fixture-project/queries/"

    def deploy(self, context):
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
        self.fixture_image = image
        self.warehouse = "http://127.0.0.1:8080"

    def init(self, context):
        manifest = {
            "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer",
            "metadata": {"name": "bigquery-native-e2e"},
            "spec": {
                "backends": BackendCatalog.from_services([{"name": "warehouse", "kind": "database",
                              "database": {"dialect": "bigquery", "database": self.project, "endpoint": self.warehouse}, "auth": {"mode": "anonymous"}}]),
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
        }
        image = os.getenv("MCPBROKER_E2E_NATIVE_DB_IMAGE", E2EImagesDefinitions.reference("mcpbroker"))
        self.step("Reconcile the BigQuery VMS into a Broker Deployment", self.register_broker, context, image, manifest)

    def register_broker(self, context, image, manifest):
        self.broker = ManagedVms(context, self.release, image).register(manifest)
        name = manifest["metadata"]["name"]
        pods = json.loads(self.release.cmd("get", "pods", "-l", f"mcpbroker/virtual-server={name}", "-o", "json"))
        pod, = pods["items"]
        self.pod = pod["metadata"]["name"]
        # Anonymous BigQuery is intentionally limited to loopback.
        self.release.cmd("debug", f"pod/{self.pod}", "--container=bigquery-fixture", "--attach=false",
                         "--profile=baseline", f"--image={self.fixture_image}", "--image-pull-policy=Never",
                         "--env=MOCK_BIGQUERY_PENDING=true", timeout=30)
        self.wait_for_fixture()
        self.release.start_forward(f"pod/{self.pod}", 8080)

    def wait_for_fixture(self):
        deadline = monotonic() + 60
        state = {}
        while monotonic() < deadline:
            pod = json.loads(self.release.cmd("get", "pod", self.pod, "-o", "json", timeout=10))
            containers = pod.get("status", {}).get("ephemeralContainerStatuses", [])
            status = next((item for item in containers if item["name"] == "bigquery-fixture"), {})
            state = status.get("state", {})
            if "running" in state:
                return
            if "terminated" in state:
                raise RuntimeError(f"BigQuery fixture container exited: {state}")
            sleep(0.5)
        raise TimeoutError(f"BigQuery fixture container did not start: {state}")

    def execute(self, context):
        try:
            self.step("Reject out-of-scope SQL before submitting a BigQuery job", self.reject_query)
            self.step("Read the pending job and all result pages with the BigQuery SDK", self.read_pages)
        finally:
            logs = self.fixture_logs()
            (context.evidence / "bigquery-http.log").write_text(logs)

    def job_requests(self):
        logs = self.fixture_logs()
        return [line for line in logs.splitlines() if self.job_path in line or self.page_path in line]

    def fixture_logs(self):
        return self.release.cmd("logs", f"pod/{self.pod}", "-c", "bigquery-fixture")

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
