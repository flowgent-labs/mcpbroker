from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler
import json


class RelayTlsEndpoint(BaseHTTPRequestHandler):
    """Terminate TLS for the local Relay Server's MCP endpoint."""

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.calls.append(json.loads(data)["method"])
        peer = HTTPConnection("127.0.0.1", self.server.relay_port, timeout=8)
        try:
            peer.request("POST", self.path, data, {"Content-Type": "application/json"})
            reply = peer.getresponse()
            body = reply.read()
            self.send_response(reply.status)
            self.send_header("Content-Type", reply.getheader("Content-Type", "application/json"))
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        finally:
            peer.close()
