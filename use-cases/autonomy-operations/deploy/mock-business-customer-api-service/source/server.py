"""Deterministic business API responses for the MCP use cases."""

import base64
import json
import os
from email import policy
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Lock
from time import sleep
from urllib.parse import parse_qs, urlsplit

class UpstreamApi(BaseHTTPRequestHandler):
    RETRIES = set()
    RETRY_LOCK = Lock()
    FILE_BYTES = bytes([0, 1, 127, 128, 255, 10])
    CLICKHOUSE_ENDPOINTS = {
        "/clickhouse/platdev/mcp": "etl_dev",
        "/clickhouse/platsit/mcp": "etl_sit",
        "/clickhouse/platuat/mcp": "etl_uat",
    }
    CLICKHOUSE_COLUMNS = [
        {"name": "job_name", "type": "String", "default_kind": "", "default_expression": ""},
        {"name": "status", "type": "LowCardinality(String)", "default_kind": "", "default_expression": ""},
        {"name": "started_at", "type": "DateTime", "default_kind": "", "default_expression": ""},
        {"name": "version_id", "type": "UInt64", "default_kind": "", "default_expression": ""},
    ]
    CLICKHOUSE_QUERIES = {
        "SELECT name, type, default_kind, default_expression FROM system.columns "
        "WHERE database = 'etl_uat' AND table = 'job_runs' ORDER BY position LIMIT 100": CLICKHOUSE_COLUMNS,
        "SELECT name, type, default_kind, default_expression FROM system.columns "
        "WHERE database = 'etl_dev' AND table = 'job_runs' ORDER BY position LIMIT 100": CLICKHOUSE_COLUMNS,
        "SELECT name, type, default_kind, default_expression FROM system.columns "
        "WHERE database = 'etl_sit' AND table = 'job_runs' ORDER BY position LIMIT 100": CLICKHOUSE_COLUMNS,
        "SELECT `status`, `version_id`, count() AS row_count FROM `etl_uat`.`job_runs` "
        "GROUP BY `status`, `version_id` ORDER BY `version_id` ASC LIMIT 2":
            [{"status": "failed", "version_id": 7, "row_count": 1}],
        "SELECT `status`, `version_id`, count() AS row_count FROM `etl_dev`.`job_runs` "
        "GROUP BY `status`, `version_id` ORDER BY `version_id` DESC LIMIT 2":
            [{"status": "failed", "version_id": 7, "row_count": 1}],
        "SELECT `status`, `job_name` FROM `etl_uat`.`job_runs` "
        "WHERE toString(`status`) = base64Decode('ZmFpbGVk') AND `version_id` >= 1 AND `version_id` <= 7 "
        "ORDER BY `version_id` ASC LIMIT 500":
            [{"status": "failed", "job_name": "settlement"}],
        "SELECT `job_name`, `status`, `started_at` FROM `etl_dev`.`job_runs` ORDER BY `version_id` DESC LIMIT 2":
            [{"job_name": "settlement", "status": "failed", "started_at": "2026-12-25 10:00:00"}],
        "SELECT `job_name`, `status`, `started_at` FROM `etl_sit`.`job_runs` ORDER BY `version_id` DESC LIMIT 2":
            [{"job_name": "settlement-sit", "status": "running", "started_at": "2026-12-25 10:00:00"}],
    }

    def reply(self, status, value, headers=None):
        data = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(data)

    @staticmethod
    def sonar_response(path, query):
        if path == "/api/issues/search":
            return {"total": 2, "issues": [
                {"key": key, "rule": "fixture:rule", "severity": severity, "type": "CODE_SMELL",
                 "message": "Fixture issue", "component": "demo:src/main.rs", "line": 1,
                 "textRange": {"startLine": 1, "endLine": 1}, "debt": "1min"}
                for key, severity in (("A", "MAJOR"), ("B", "MINOR"))
            ]}
        if path == "/api/sources/issue_snippets":
            key = query["issueKey"][0]
            return {"demo:src/main.rs": {"sources": [{"line": 1, "code": f"<b>line-{key}</b>"}]}}
        if path == "/api/measures/component_tree":
            return {"paging": {"total": 0}, "components": []}
        return None

    @staticmethod
    def mock_claims(authorization):
        try:
            claims = authorization.removeprefix("Bearer ").split(".")[1]
            return json.loads(base64.urlsafe_b64decode(claims + "=" * (-len(claims) % 4)))
        except (ValueError, IndexError):
            return {}

    def do_GET(self):
        request = urlsplit(self.path)
        path = request.path
        if path == "/healthz":
            return self.reply(200, {"status": "ok"})
        if path == "/fixture/files/download":
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(self.FILE_BYTES)))
            self.end_headers()
            self.wfile.write(self.FILE_BYTES)
            return
        if path == "/fixture/files/session":
            return self.reply(200, {"forwarded": "X-MCP-Session-ID" in self.headers})
        if path == "/fixture/files/slow":
            sleep(3)
            try:
                return self.reply(200, {"status": "ok"})
            except (BrokenPipeError, ConnectionResetError):
                return
        if path == "/nexus/service/rest/v1/search":
            repository = parse_qs(request.query).get("repository", [None])[0]
            versions = {"releases": "2.4.1", "snapshots": "2.4.2-SNAPSHOT"}
            if repository not in versions:
                return self.reply(400, {"error": "expected an approved Maven repository"})
            return self.reply(200, {"items": [{
                "group": "com.example.payments", "name": "clearing-client",
                "version": versions[repository], "repository": repository, "assets": [],
            }]})
        if path == "/iq/api/v2/applications/payments/reports/settlement-scan/policy":
            return self.reply(200, {"application": {"id": "settlement"}, "components": []})
        if path == "/iq/api/v2/reports/applications/settlement/history":
            return self.reply(200, {"reports": [{"scanId": "settlement-scan", "stage": "release"}]})
        if path.startswith("/api/"):
            claims = self.mock_claims(self.headers.get("Authorization", ""))
            audience = claims.get("aud", [])
            if isinstance(audience, str):
                audience = [audience]
            if "sonarqube" not in audience or "sonar.read" not in claims.get("scope", "").split():
                return self.reply(401, {"error": "expected SonarQube upstream credentials"})
        query = parse_qs(request.query)
        if path == "/api/issues/search":
            project = query.get("components", query.get("componentKeys", ["demo"]))[0]
            if project.startswith("retry-"):
                with self.RETRY_LOCK:
                    first_attempt = project not in self.RETRIES
                    self.RETRIES.add(project)
                if first_attempt:
                    return self.reply(503, {"error": "fixture retry"}, {"Retry-After": "0"})
        if (sonar := self.sonar_response(path, query)) is not None:
            return self.reply(200, sonar)
        if path == "/ping":
            return self.reply(200, {"pong": True, "query": query})
        return self.reply(404, {"error": "unknown fixture path"})

    def do_POST(self):
        if self.path == "/fixture/files/upload":
            data = self.rfile.read(int(self.headers["Content-Length"]))
            content_type = self.headers["Content-Type"].encode("ascii")
            message = BytesParser(policy=policy.default).parsebytes(b"Content-Type: " + content_type + b"\r\n\r\n" + data)
            if [part.get_payload(decode=True) for part in message.iter_parts()
                if part.get_param("name", header="content-disposition") == "file"] != [self.FILE_BYTES]:
                return self.reply(400, {"error": "uploaded bytes did not match the fixture"})
            return self.reply(200, {"session": self.headers.get("X-MCP-Session-ID"), "size": len(self.FILE_BYTES)})
        database = self.CLICKHOUSE_ENDPOINTS.get(self.path)
        if not database:
            return self.reply(404, {})
        message = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        method = message["method"]
        if method == "notifications/initialized":
            self.send_response(202)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if method == "initialize":
            result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                      "serverInfo": {"name": "clickhouse-fixture", "version": "1"}}
        elif method == "tools/list":
            result = {"tools": [{"name": "run_query", "inputSchema": {"type": "object"}}]}
        elif method == "tools/call":
            params = message["params"]
            query = " ".join(params["arguments"]["query"].split())
            if f"FROM `{database}`." not in query and f"WHERE database = '{database}'" not in query:
                return self.reply(400, {"error": "query target does not match the ClickHouse environment"})
            rows = self.CLICKHOUSE_QUERIES.get(query)
            if params["name"] != "run_query" or rows is None:
                return self.reply(200, {"jsonrpc": "2.0", "id": message["id"],
                                        "error": {"code": -32602, "message": "unexpected fixture query"}})
            result = {"content": [], "structuredContent": {"rows": rows}}
        else:
            return self.reply(200, {"jsonrpc": "2.0", "id": message.get("id"),
                                    "error": {"code": -32601, "message": "unknown MCP method"}})
        return self.reply(200, {"jsonrpc": "2.0", "id": message["id"], "result": result})


class CustomerApiHandler(UpstreamApi):
    configurations = {
        "cust-1001": {"region": "eu-west-1", "settlementCurrency": "EUR", "settlementTimeZone": "Europe/Paris"},
        "cust-2001": {"region": "us-east-1", "settlementCurrency": "USD", "settlementTimeZone": "America/New_York"},
    }

    def do_GET(self):
        path = urlsplit(self.path).path.split("/")
        if len(path) == 5 and path[1:3] == ["v1", "customers"] and path[4] == "configuration":
            customer_id = path[3]
            configuration = self.configurations.get(customer_id)
            if configuration is None:
                return self.reply(404, {"code": "CUSTOMER_NOT_FOUND", "customerId": customer_id})
            return self.reply(200, {"customerId": customer_id, **configuration})
        return super().do_GET()


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", int(os.environ.get("MOCK_PORT", "8080"))),
                        CustomerApiHandler).serve_forever()
