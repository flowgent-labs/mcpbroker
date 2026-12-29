"""Send an approved command as MCP over a verified HTTP CONNECT tunnel."""

from contextlib import ExitStack
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import ssl
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from verifier.context import BaseVerifier, Mcp
from util.host import Host


class RelayTlsEndpoint(BaseHTTPRequestHandler):
    """Terminate TLS for the local Relay Server's MCP endpoint."""

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.calls.append(json.loads(data))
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

    @staticmethod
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
        client_cert, client_key, client_csr = (work / f"client.{extension}" for extension in ("pem", "key", "csr"))
        client_extensions = work / "client-extensions"
        client_extensions.write_text("basicConstraints=critical,CA:FALSE\nextendedKeyUsage=clientAuth\n")
        subprocess.run([
            "openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=Broker fixture",
            "-keyout", client_key, "-out", client_csr,
        ], check=True, capture_output=True)
        subprocess.run([
            "openssl", "x509", "-req", "-in", client_csr, "-CA", ca, "-CAkey", ca_key,
            "-CAserial", ca.with_suffix(".srl"), "-days", "1", "-extfile", client_extensions,
            "-out", client_cert,
        ], check=True, capture_output=True)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        tls.load_verify_locations(ca)
        tls.verify_mode = ssl.CERT_REQUIRED
        return ca, tls, client_cert, client_key


class E2ES02ConnectCommandVerifier(BaseVerifier):
    def deploy(self, context):
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)

    def init(self, context):
        self.relay_port = Host.available_port()
        self.broker_port = Host.available_port()

    def execute(self, context):
        with TemporaryDirectory(prefix="mcpbroker-e2e-connect-") as directory, ExitStack() as stack:
            work = Path(directory)
            ca, tls, client_cert, client_key = RelayTlsEndpoint.fixture_tls(work)
            self.broker_env = {**os.environ, "FIXTURE_CLIENT_KEY": client_key.read_text()}
            endpoint = ThreadingHTTPServer(("127.0.0.1", 0), RelayTlsEndpoint)
            endpoint.relay_port = self.relay_port
            endpoint.calls = []
            endpoint.socket = tls.wrap_socket(endpoint.socket, server_side=True)
            Thread(target=endpoint.serve_forever, daemon=True).start()
            stack.callback(endpoint.server_close)
            stack.callback(endpoint.shutdown)
            terminal = f"https://127.0.0.1:{endpoint.server_port}/mcp"
            proxy = f"http://127.0.0.1:{self.relay_port}/"
            relay_config = work / "relayer.json"
            relay_config.write_text(json.dumps({
                "broker": {"protocol": {"namespace_separator": "_"}},
                "relayer": {
                    "transport": {"type": "CONNECT", "connect": {"listen": f"127.0.0.1:{self.relay_port}"}},
                    "backends": {
                        "tls-ingress": {"kind": "api", "endpoint": terminal, "strip_meta": False},
                        "command-exec": {"kind": "command", "rules": {
                            "echo": {"program": "/bin/echo", "argv": [["troubleshooting-connect-ok"]]},
                        }},
                    },
                },
            }))
            stack.enter_context(Host.service([self.binary, "-c", relay_config, "relay", "--server"], self.relay_port, cwd=work))
            manifest = work / "command.v1.virtualmcpserver.json"
            manifest.write_text(json.dumps({
                "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer", "metadata": {"name": "connect-command"},
                "spec": {
                    "backends": [
                        {"name": "relay-bridge", "kind": "relay",
                         "tunnel": {"type": "cOnNeCt", "endpoint": proxy}, "tls": {"mode": "nOnE"}},
                        {"name": "command-exec", "kind": "command", "endpoint": terminal, "tunnelRef": "relay-bridge",
                         "tls": {"mode": "MTLS", "certVerify": True, "caCert": ca.read_text(),
                                 "clientCert": client_cert.read_text(), "clientKeyEnv": "FIXTURE_CLIENT_KEY"}},
                    ],
                    "virtualTools": [{
                        "name": "connect-command",
                        "inputSchema": {"type": "object", "additionalProperties": False},
                        "pipeline": [
                            {"id": "result", "kind": "command", "spec": {
                                "backendRef": "command-exec",
                                "invoke": {"command": "echo", "args": ["troubleshooting-connect-ok"]},
                            }},
                            {"id": "done", "kind": "return", "spec": {"from": "$result"}},
                        ],
                    }],
                },
            }))
            broker_config = work / "broker.json"
            broker_config.write_text(json.dumps({
                "server": {"broker": {"bind": f"127.0.0.1:{self.broker_port}"}},
                "broker": {"protocol": {"namespace_separator": "_"}},
            }))
            stack.enter_context(Host.service([self.binary, "-c", broker_config, "broker", "--manifest", manifest], self.broker_port, cwd=work, env=self.broker_env))
            result = self.step("MCP command through CONNECT with the client key from the environment", Mcp.call,
                               f"http://127.0.0.1:{self.broker_port}/mcp", "connect-command")
            assert result["exit_code"] == 0 and result["stdout"] == "troubleshooting-connect-ok\n", result
            assert len(endpoint.calls) == 1, endpoint.calls
            request = endpoint.calls[0]
            assert request["jsonrpc"] == "2.0" and request["method"] == "tools/call", request
            assert request["params"]["name"] == "command-exec_connect-command", request
            assert request["params"]["arguments"]["args"] == ["troubleshooting-connect-ok"], request

            resource = json.loads(manifest.read_text())
            del next(backend for backend in resource["spec"]["backends"] if backend["name"] == "command-exec")["tls"]["caCert"]
            untrusted_url = self.alternate_broker(stack, work, "untrusted", resource)
            reply = self.step("Reject an untrusted TLS certificate on the permitted CONNECT origin", Mcp.rpc,
                              untrusted_url, "tools/call", {"name": "connect-command"})
            assert reply["result"]["isError"] is True and endpoint.calls == [request], reply

            denied_proxy = Host.available_port()
            rejected_config = json.loads(relay_config.read_text())
            rejected_config["relayer"]["transport"]["connect"]["listen"] = f"127.0.0.1:{denied_proxy}"
            del rejected_config["relayer"]["backends"]["tls-ingress"]
            denied_relay_config = work / "denied-relayer.json"
            denied_relay_config.write_text(json.dumps(rejected_config))
            stack.enter_context(Host.service([self.binary, "-c", denied_relay_config, "relay", "--server"], denied_proxy, cwd=work))
            resource = json.loads(manifest.read_text())
            next(backend for backend in resource["spec"]["backends"] if backend["name"] == "relay-bridge")["tunnel"]["endpoint"] = f"http://127.0.0.1:{denied_proxy}/"
            denied_url = self.alternate_broker(stack, work, "denied", resource)
            reply = self.step("Reject a CONNECT origin outside the relay allowlist", Mcp.rpc,
                              denied_url, "tools/call", {"name": "connect-command"})
            assert reply["result"]["isError"] is True and endpoint.calls == [request], reply

    def alternate_broker(self, stack, work, name, resource):
        port = Host.available_port()
        manifest = work / f"{name}.v1.virtualmcpserver.json"
        manifest.write_text(json.dumps(resource))
        settings = json.loads((work / "broker.json").read_text())
        settings["server"]["broker"]["bind"] = f"127.0.0.1:{port}"
        config = work / f"{name}-broker.json"
        config.write_text(json.dumps(settings))
        stack.enter_context(Host.service([self.binary, "-c", config, "broker", "--manifest", manifest], port, cwd=work, env=self.broker_env))
        return f"http://127.0.0.1:{port}/mcp"
