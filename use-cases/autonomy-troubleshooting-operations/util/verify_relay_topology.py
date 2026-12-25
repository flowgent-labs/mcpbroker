"""Verify namespaced relay hops and TLS through an allowlisted CONNECT chain."""

import argparse
from contextlib import ExitStack
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import ssl
import subprocess
from tempfile import TemporaryDirectory
import threading

if __package__:
    from .compare_sources import port, request, rpc, service
else:
    from compare_sources import port, request, rpc, service

ROOT = Path(__file__).resolve().parents[3]


class Origin(BaseHTTPRequestHandler):
    def log_message(self, _format, *args):
        pass

    def do_GET(self):
        payload = b"TLS reached the approved origin"
        self.send_response(200)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        method = req["method"]
        if method == "initialize":
            result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}}
        elif method == "notifications/initialized":
            self.send_response(202)
            self.end_headers()
            return
        elif method == "tools/list":
            result = {"tools": [{"name": "read", "inputSchema": {"type": "object"}}]}
        elif method == "tools/call" and req["params"]["name"] == "read":
            result = {"content": [{"type": "text", "text": "two relay namespaces"}]}
        elif method == "tools/call" and req["params"]["name"] == "auth-peer__relay-auth":
            if (self.headers.get("Authorization") != "Basic fixture"
                    or self.headers.get("Cookie") != "test=relay"):
                self.send_error(401)
                return
            result = {
                "content": [],
                "structuredContent": {"exit_code": 0, "stdout": "relay credentials applied"},
            }
        else:
            self.send_error(400)
            return
        payload = json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def origin(stack, tls=None):
    server = ThreadingHTTPServer(("127.0.0.1", 0), Origin)
    if tls:
        server.socket = tls.wrap_socket(server.socket, server_side=True)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    stack.callback(server.server_close)
    stack.callback(server.shutdown)
    return server.server_port


def connect(proxy, target, trust):
    downstream = http.client.HTTPConnection("127.0.0.1", proxy, timeout=8)
    downstream.set_tunnel("127.0.0.1", target)
    try:
        downstream.connect()
        with trust.wrap_socket(downstream.sock, server_hostname="127.0.0.1") as secured:
            secured.sendall(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            response = http.client.HTTPResponse(secured)
            response.begin()
            assert response.status == 200
            assert response.read() == b"TLS reached the approved origin"
    finally:
        downstream.close()


def wrapper(name, kind, options):
    return {
        "name": name,
        "inputSchema": {"type": "object", "additionalProperties": False},
        "pipeline": [
            {"id":"result","kind":kind,"spec":options},
            {"id":"done","kind":"return","spec":{"from":"$result"}},
        ],
    }


def fixture_tls(work):
    ca, ca_key = work / "ca.pem", work / "ca-key.pem"
    cert, key, csr = work / "cert.pem", work / "key.pem", work / "request.pem"
    extensions = work / "server-extensions"
    extensions.write_text(
        "basicConstraints=critical,CA:FALSE\nsubjectAltName=IP:127.0.0.1\n"
        "keyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid,issuer\n"
    )
    subprocess.run([
        "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
        "-subj", "/CN=Relay fixture CA", "-days", "1",
        "-addext", "basicConstraints=critical,CA:TRUE",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign",
        "-addext", "subjectKeyIdentifier=hash",
        "-keyout", ca_key, "-out", ca,
    ], check=True, capture_output=True)
    subprocess.run([
        "openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes",
        "-subj", "/CN=localhost", "-keyout", key, "-out", csr,
    ], check=True, capture_output=True)
    subprocess.run([
        "openssl", "x509", "-req", "-in", csr, "-CA", ca, "-CAkey", ca_key,
        "-CAcreateserial", "-days", "1", "-extfile", extensions, "-out", cert,
    ], check=True, capture_output=True)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    return ca, tls


def verify(binary):
    with TemporaryDirectory(prefix="mcpbroker-relay-topology-") as directory, ExitStack() as stack:
        work = Path(directory)
        ca, tls = fixture_tls(work)
        plain = origin(stack)
        secured = origin(stack, tls)
        server2, proxy2, server1, proxy1, proxy0 = [port() for _ in range(5)]

        def start(role, address, peer=None, backends=None):
            relay = {"transport": {"type": "connect", "connect": {"listen": f"127.0.0.1:{address}"}}}
            if role == "bridge":
                relay["transport"]["connect"]["server_endpoint"] = f"http://127.0.0.1:{peer}/"
                relay["bridge"] = {"listen": f"127.0.0.1:{address}"}
            else:
                relay["backends"] = backends
            config = work / f"{role}-{address}.json"
            config.write_text(json.dumps({"relayer": relay}))
            stack.enter_context(service([binary, "-c", config, "relay", "--" + role], address, cwd=work))

        start("server", server2, backends={
            "origin": {"kind": "upstream", "url": f"http://127.0.0.1:{plain}/mcp"},
            "command-exec": {"kind": "command", "allow_executables": ["echo"]},
        })
        start("bridge", proxy2, server2)
        start("server", server1, backends={"west": {"kind": "relay", "endpoint": f"http://127.0.0.1:{proxy2}/mcp"}})
        start("bridge", proxy1, server1)
        reply = rpc(proxy1, request("tools/list", rpc_id=1))
        assert [tool["name"] for tool in reply["result"]["tools"]] == ["west__origin__read"], reply
        reply = rpc(proxy1, request("tools/call", {"name": "west__origin__read", "arguments": {}}, 2))
        assert reply["result"]["content"][0]["text"] == "two relay namespaces", reply
        reply = rpc(proxy1, request("tools/call", {
            "name": "west__command-exec__echo",
            "arguments": {"shell": "bash", "command": "echo", "args": ["scoped command"]},
        }, 3))
        assert reply["result"]["structuredContent"]["stdout"] == "scoped command\n", reply

        tunnel_server, tunnel_proxy = port(), port()
        start("server", tunnel_server, backends={
            "https-origin": {"kind": "upstream", "url": f"https://127.0.0.1:{secured}/"},
            "http-origin": {"kind": "upstream", "url": f"http://127.0.0.1:{plain}/"},
        })
        start("bridge", tunnel_proxy, tunnel_server)
        start("bridge", proxy0, tunnel_proxy)
        trust = ssl.create_default_context(cafile=str(ca))
        connect(proxy0, secured, trust)
        for address in (plain, port()):
            try:
                connect(proxy0, address, trust)
            except OSError:
                pass
            else:
                raise AssertionError("unapproved CONNECT destination was accepted")
        broker = port()
        manifest = work / "virtual.json"
        upstream = f"https://127.0.0.1:{secured}"
        relay_token, relay_cookie = work / "relay-token", work / "relay-cookie"
        relay_token.write_text("Basic fixture\n")
        relay_cookie.write_text("test=relay\n")
        manifest.write_text(json.dumps({
            "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer",
            "metadata": {"name": "topology-probe"},
            "spec": {
                "namespaceSeparator": "_",
                "backends": {
                    "tunnel": {"kind":"relay", "endpoint":f"http://127.0.0.1:{proxy0}/", "relay_protocol":"connect"},
                    "origin": {"kind":"upstream", "endpoint":upstream + "/mcp"},
                    "web": {"kind":"upstream", "endpoint":upstream, "relay":"tunnel"},
                    "rpc-peer": {"kind":"relay", "endpoint":f"http://127.0.0.1:{proxy1}/mcp"},
                    "command-exec": {"kind":"command", "endpoint":"rpc-peer"},
                    "host-exec": {"kind":"command", "allow_executables":["echo"]},
                    "auth-peer": {
                        "kind": "command", "endpoint": f"http://127.0.0.1:{plain}/mcp",
                        "auth": {"static": {
                            "web_token_file": str(relay_token),
                            "cookie_token_file": str(relay_cookie),
                        }},
                    },
                },
                "virtualTools": [
                    wrapper("tls-mcp", "proxy", {"upstream":"origin", "relay":"tunnel", "tool":"read"}),
                    wrapper("tls-http", "http", {"upstream":"web", "method":"GET", "path":"/"}),
                    wrapper("remote-command", "command", {"backend":"command-exec", "via":["west"],
                        "command":"echo","args":["broker command"]}),
                    wrapper("local-command", "command", {"backend":"host-exec",
                        "command":"echo","args":["local approved command"]}),
                    wrapper("relay-auth", "command", {"backend": "auth-peer", "command": "echo"}),
                ],
            },
        }))
        config = work / "broker.json"
        config.write_text(json.dumps({
            "server":{"broker":{"bind":f"127.0.0.1:{broker}"}},
            "broker":{"virtual_mcp_server":{"name":"topology-probe","manifest":str(manifest)}},
        }))
        env = {**os.environ, "SSL_CERT_FILE": str(ca)}
        stack.enter_context(service([binary, "-c", config, "broker"], broker, env=env, cwd=work))
        for name, expected in (
            ("tls-mcp", "two relay namespaces"),
            ("tls-http", "TLS reached the approved origin"),
            ("remote-command", "broker command"),
            ("local-command", "local approved command"),
            ("relay-auth", "relay credentials applied"),
        ):
            reply = rpc(broker, request("tools/call", {"name":name}, name))
            assert not reply["result"].get("isError"), reply
            assert expected in reply["result"]["content"][0]["text"], reply
        print("PASS namespaced discovery, multi-hop MCP and commands, and allowlisted CONNECT with verified TLS for Broker HTTP and MCP")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/mcpbroker")
    verify(parser.parse_args().binary.resolve(strict=True))
