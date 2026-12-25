"""Deterministic business API responses for the MCP use cases."""

import base64
import json
from email import policy
from email.parser import BytesParser
from threading import Lock
from time import sleep
from urllib.parse import parse_qs, urlsplit

if __package__:
    from .mock_http import JsonHandler, serve
else:
    from mock_http import JsonHandler, serve

RETRIES = set()
RETRY_LOCK = Lock()
FILE_BYTES = bytes([0, 1, 127, 128, 255, 10])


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


def mock_claims(authorization):
    try:
        claims = authorization.removeprefix("Bearer ").split(".")[1]
        return json.loads(base64.urlsafe_b64decode(claims + "=" * (-len(claims) % 4)))
    except (ValueError, IndexError):
        return {}


class Handler(JsonHandler):
    def do_GET(self):
        request = urlsplit(self.path)
        path = request.path
        if path == "/healthz":
            return self.reply(200, {"status": "ok"})
        if path == "/fixture/files/download":
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(FILE_BYTES)))
            self.end_headers()
            self.wfile.write(FILE_BYTES)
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
            return self.reply(200, {"items": [{
                "group": "com.example.payments", "name": "clearing-client",
                "version": "2.4.1", "repository": "releases", "assets": [],
            }]})
        if path == "/iq/api/v2/applications/payments/reports/settlement-scan/policy":
            return self.reply(200, {"application": {"id": "settlement"}, "components": []})
        if path == "/iq/api/v2/reports/applications/settlement/history":
            return self.reply(200, {"reports": [{"scanId": "settlement-scan", "stage": "release"}]})
        if path.startswith("/api/"):
            claims = mock_claims(self.headers.get("Authorization", ""))
            audience = claims.get("aud", [])
            if isinstance(audience, str):
                audience = [audience]
            if "sonarqube" not in audience or "sonar.read" not in claims.get("scope", "").split():
                return self.reply(401, {"error": "expected SonarQube upstream credentials"})
        query = parse_qs(request.query)
        if path == "/api/issues/search":
            project = query.get("components", query.get("componentKeys", ["demo"]))[0]
            if project.startswith("retry-"):
                with RETRY_LOCK:
                    first_attempt = project not in RETRIES
                    RETRIES.add(project)
                if first_attempt:
                    return self.reply(503, {"error": "fixture retry"}, {"Retry-After": "0"})
        if (sonar := sonar_response(path, query)) is not None:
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
                if part.get_param("name", header="content-disposition") == "file"] != [FILE_BYTES]:
                return self.reply(400, {"error": "uploaded bytes did not match the fixture"})
            return self.reply(200, {"session": self.headers.get("X-MCP-Session-ID"), "size": len(FILE_BYTES)})
        if self.path != "/clickhouse/mcp":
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
            expected = "SELECT `job_name`, `status`, `started_at` FROM `etl_dev`.`job_runs` ORDER BY `started_at` DESC LIMIT 2"
            if params["name"] != "run_query" or query != expected:
                return self.reply(200, {"jsonrpc": "2.0", "id": message["id"],
                                        "error": {"code": -32602, "message": "unexpected fixture query"}})
            result = {"content": [], "structuredContent": {"rows": [{"job_name": "settlement", "status": "failed"}]}}
        else:
            return self.reply(200, {"jsonrpc": "2.0", "id": message.get("id"),
                                    "error": {"code": -32601, "message": "unknown MCP method"}})
        return self.reply(200, {"jsonrpc": "2.0", "id": message["id"], "result": result})
