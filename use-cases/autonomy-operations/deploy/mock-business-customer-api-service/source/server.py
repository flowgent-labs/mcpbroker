"""Deterministic business API responses for the MCP use cases."""

import base64
import json
import os
from email import policy
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Lock
from time import sleep
from urllib.parse import parse_qs, urlsplit


class BusinessResponses:
    @staticmethod
    def load(service):
        directory = Path(__file__).with_name("mockdata")
        return json.loads((directory / f"biz-mock-resps-{service}.json").read_text())


class UpstreamApi(BaseHTTPRequestHandler):
    RETRIES = set()
    RETRY_LOCK = Lock()
    CLICKHOUSE = BusinessResponses.load("clickhouse")
    SONAR = BusinessResponses.load("sonarqube")
    IQ = BusinessResponses.load("sonatype-iq")
    NEXUS = BusinessResponses.load("sonatype-nexus")
    HTTP = BusinessResponses.load("http-fixtures")
    FILE_BYTES = bytes.fromhex(HTTP["files"]["downloadHex"])

    def reply(self, status, value, headers=None):
        data = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(data)

    @classmethod
    def sonar_response(cls, path, query):
        if path == "/api/issues/search":
            return cls.SONAR["issues"]
        if path == "/api/sources/issue_snippets":
            key = query["issueKey"][0]
            component, = cls.SONAR["snippet"]
            source, = cls.SONAR["snippet"][component]["sources"]
            return {component: {"sources": [{**source, "code": source["code"].format(key=key)}]}}
        if path == "/api/measures/component_tree":
            return cls.SONAR["measures"]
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
            return self.reply(200, self.HTTP["ok"])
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
                return self.reply(200, self.HTTP["ok"])
            except (BrokenPipeError, ConnectionResetError):
                return
        if path == "/nexus/service/rest/v1/search":
            repository = parse_qs(request.query).get("repository", [None])[0]
            response = self.NEXUS["repositories"].get(repository)
            if response is None:
                return self.reply(400, self.NEXUS["invalidRepository"])
            return self.reply(200, response)
        if path in self.IQ:
            return self.reply(200, self.IQ[path])
        if path.startswith("/api/"):
            claims = self.mock_claims(self.headers.get("Authorization", ""))
            audience = claims.get("aud", [])
            if isinstance(audience, str):
                audience = [audience]
            if "sonarqube" not in audience or "sonar.read" not in claims.get("scope", "").split():
                return self.reply(401, self.SONAR["credentialsRequired"])
        query = parse_qs(request.query)
        if path == "/api/issues/search":
            project = query.get("components", query.get("componentKeys", ["demo"]))[0]
            if project.startswith("retry-"):
                with self.RETRY_LOCK:
                    first_attempt = project not in self.RETRIES
                    self.RETRIES.add(project)
                if first_attempt:
                    return self.reply(503, self.SONAR["retry"], {"Retry-After": "0"})
        if (sonar := self.sonar_response(path, query)) is not None:
            return self.reply(200, sonar)
        if path == "/ping":
            return self.reply(200, {**self.HTTP["pong"], "query": query})
        return self.reply(404, self.HTTP["notFound"])

    def do_POST(self):
        if self.path == "/fixture/files/upload":
            data = self.rfile.read(int(self.headers["Content-Length"]))
            content_type = self.headers["Content-Type"].encode("ascii")
            message = BytesParser(policy=policy.default).parsebytes(b"Content-Type: " + content_type + b"\r\n\r\n" + data)
            if [part.get_payload(decode=True) for part in message.iter_parts()
                if part.get_param("name", header="content-disposition") == "file"] != [self.FILE_BYTES]:
                return self.reply(400, self.HTTP["files"]["badUpload"])
            return self.reply(200, {"session": self.headers.get("X-MCP-Session-ID"), "size": len(self.FILE_BYTES)})
        database = self.CLICKHOUSE["endpoints"].get(self.path)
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
            result = self.CLICKHOUSE["initialize"]
        elif method == "tools/list":
            result = self.CLICKHOUSE["tools"]
        elif method == "tools/call":
            params = message["params"]
            query = " ".join(params["arguments"]["query"].split())
            if f"FROM `{database}`." not in query and f"WHERE database = '{database}'" not in query:
                return self.reply(400, self.CLICKHOUSE["targetMismatch"])
            rows = self.CLICKHOUSE["queries"].get(query)
            if rows == "columns":
                rows = self.CLICKHOUSE["columns"]
            if params["name"] != "run_query" or rows is None:
                return self.reply(200, {"jsonrpc": "2.0", "id": message["id"],
                                        "error": self.CLICKHOUSE["unexpectedQuery"]})
            result = {"content": [], "structuredContent": {"rows": rows}}
        else:
            return self.reply(200, {"jsonrpc": "2.0", "id": message.get("id"),
                                    "error": self.CLICKHOUSE["unknownMethod"]})
        return self.reply(200, {"jsonrpc": "2.0", "id": message["id"], "result": result})


class CustomerApiHandler(UpstreamApi):
    responses = BusinessResponses.load("customer")

    def do_GET(self):
        path = urlsplit(self.path).path.split("/")
        if len(path) == 5 and path[1:3] == ["v1", "customers"] and path[4] == "configuration":
            customer_id = path[3]
            configuration = self.responses["configurations"].get(customer_id)
            if configuration is None:
                return self.reply(404, {**self.responses["notFound"], "customerId": customer_id})
            return self.reply(200, {"customerId": customer_id, **configuration})
        return super().do_GET()


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", int(os.environ.get("MOCK_PORT", "8080"))),
                        CustomerApiHandler).serve_forever()
