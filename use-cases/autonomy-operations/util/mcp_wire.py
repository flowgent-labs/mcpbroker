"""Capture the actual MCP HTTP exchanges in an isolated OpenCode E2E pod."""

from http.client import HTTPConnection, HTTPSConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import ssl
import sys
from threading import Lock
from time import monotonic
from urllib.parse import urlsplit


class McpWire(BaseHTTPRequestHandler):
    lock = Lock()
    request_headers = ("Accept", "Content-Type", "Mcp-Session-Id", "MCP-Protocol-Version", "Last-Event-ID", "Authorization")
    response_headers = ("Content-Type", "Content-Length", "Mcp-Session-Id", "MCP-Protocol-Version")
    capture_limit = 8 * 1024 * 1024

    @staticmethod
    def json_or_text(body):
        try:
            return json.loads(body) if body else None
        except (ValueError, UnicodeError):
            return body.decode(errors="replace")

    def forward(self):
        path = urlsplit(self.path).path
        if path == "/healthz":
            self.send_response(200)
            self.end_headers()
            return
        target = self.server.targets.get(path.removeprefix("/mcp/")) if path.startswith("/mcp/") else None
        if target is None:
            self.send_error(404)
            return
        started = monotonic()
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        headers = {key: self.headers[key] for key in self.request_headers if key in self.headers}
        record = {"event": "mcp_http", "route": path, "target": target.geturl(),
                  "request": {"method": self.command, "body": self.json_or_text(body)}}
        if target.scheme == "https":
            tls = ssl.create_default_context(cafile=os.getenv("MCP_WIRE_CA_FILE"))
            client = HTTPSConnection(target.hostname, target.port, context=tls, timeout=45)
        else:
            client = HTTPConnection(target.hostname, target.port, timeout=45)
        captured = bytearray()
        sent_headers = False
        try:
            client.request(self.command, target.path, body, headers)
            response = client.getresponse()
            record["response"] = {"status": response.status, "contentType": response.getheader("Content-Type")}
            self.send_response(response.status)
            for key in self.response_headers:
                if value := response.getheader(key):
                    self.send_header(key, value)
            self.end_headers()
            sent_headers = True
            while chunk := response.read1(65536):
                remaining = self.capture_limit - len(captured)
                captured.extend(chunk[:remaining])
                if len(chunk) > remaining:
                    record["response"]["truncated"] = True
                self.wfile.write(chunk)
                self.wfile.flush()
        except OSError as error:
            record["error"] = str(error)
            if not sent_headers:
                self.send_error(502)
        finally:
            client.close()
            if "response" in record:
                record["response"]["body"] = self.json_or_text(captured)
            record["durationMs"] = round((monotonic() - started) * 1000, 2)
            payload = json.dumps(record)
            with self.lock:
                # Keep each CRI log line well below the container log record limit.
                for offset in range(0, len(payload), 1500):
                    line = {"event": "mcp_http", "offset": offset, "payload": payload[offset:offset + 1500],
                            "last": offset + 1500 >= len(payload)}
                    sys.stdout.write(json.dumps(line) + "\n")
                    sys.stdout.flush()

    do_GET = forward
    do_POST = forward
    do_DELETE = forward

    @classmethod
    def serve(cls):
        targets = {name: urlsplit(url) for name, url in json.loads(os.environ["MCP_WIRE_TARGETS"]).items()}
        with ThreadingHTTPServer(("0.0.0.0", 8082), cls) as server:
            server.targets = targets
            server.serve_forever()


if __name__ == "__main__":
    McpWire.serve()
