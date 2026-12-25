"""Send an approved command as MCP over a verified HTTP CONNECT tunnel."""

from util.relay_tls import RelayTlsEndpoint
from contextlib import ExitStack
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from util.verify import call, rpc
from util.verify_relay_topology import fixture_tls, port, service, wrapper
from util.context import BaseVerifier


class E2ES02ConnectCommandVerifier(BaseVerifier):
    def deploy(self, context):
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)

    def init(self, context):
        self.relay_port = port()
        self.broker_port = port()

    def execute(self, context):
        with TemporaryDirectory(prefix="mcpbroker-e2e-connect-") as directory, ExitStack() as stack:
            work = Path(directory)
            ca, tls = fixture_tls(work)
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
                "relayer": {
                    "transport": {"type": "connect", "connect": {"listen": f"127.0.0.1:{self.relay_port}"}},
                    "backends": {
                        "tls-ingress": {"kind": "upstream", "url": terminal, "strip_meta": False},
                        "command-exec": {"kind": "command", "rules": {
                            "echo": {"program": "/bin/echo", "argv": [["troubleshooting-connect-ok"]]},
                        }},
                    },
                },
            }))
            stack.enter_context(service([self.binary, "-c", relay_config, "relay", "--server"], self.relay_port, cwd=work))
            manifest = work / "command.v1.virtualmcpserver.json"
            manifest.write_text(json.dumps({
                "apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer", "metadata": {"name": "connect-command"},
                "spec": {
                    "backends": {
                        "tunnel": {"kind": "relay", "endpoint": proxy, "relay_protocol": "connect"},
                        "command-exec": {"kind": "command", "endpoint": terminal, "relay": "tunnel"},
                    },
                    "virtualTools": [wrapper("connect-command", "command", {
                        "backend": "command-exec", "command": "echo", "args": ["troubleshooting-connect-ok"],
                    })],
                },
            }))
            broker_config = work / "broker.json"
            broker_config.write_text(json.dumps({
                "server": {"broker": {"bind": f"127.0.0.1:{self.broker_port}"}},
                "broker": {"virtual_mcp_server": {"name": "connect-command", "manifest": str(manifest)}},
            }))
            env = {**os.environ, "SSL_CERT_FILE": str(ca)}
            stack.enter_context(service([self.binary, "-c", broker_config, "broker"], self.broker_port, env=env, cwd=work))
            result = self.step("MCP command through the allowlisted CONNECT origin", call,
                               f"http://127.0.0.1:{self.broker_port}/mcp", "connect-command")
            assert result["exit_code"] == 0 and result["stdout"] == "troubleshooting-connect-ok\n", result
            assert endpoint.calls == ["tools/call"], endpoint.calls

            denied_proxy, denied_broker = port(), port()
            rejected_config = json.loads(relay_config.read_text())
            rejected_config["relayer"]["transport"]["connect"]["listen"] = f"127.0.0.1:{denied_proxy}"
            del rejected_config["relayer"]["backends"]["tls-ingress"]
            denied_relay_config = work / "denied-relayer.json"
            denied_relay_config.write_text(json.dumps(rejected_config))
            stack.enter_context(service([self.binary, "-c", denied_relay_config, "relay", "--server"], denied_proxy, cwd=work))
            resource = json.loads(manifest.read_text())
            resource["spec"]["backends"]["tunnel"]["endpoint"] = f"http://127.0.0.1:{denied_proxy}/"
            denied_manifest = work / "denied-command.v1.virtualmcpserver.json"
            denied_manifest.write_text(json.dumps(resource))
            settings = json.loads(broker_config.read_text())
            settings["server"]["broker"]["bind"] = f"127.0.0.1:{denied_broker}"
            settings["broker"]["virtual_mcp_server"]["manifest"] = str(denied_manifest)
            denied_broker_config = work / "denied-broker.json"
            denied_broker_config.write_text(json.dumps(settings))
            stack.enter_context(service([self.binary, "-c", denied_broker_config, "broker"], denied_broker, env=env, cwd=work))
            reply = self.step("Reject a CONNECT origin outside the relay allowlist", rpc,
                              f"http://127.0.0.1:{denied_broker}/mcp", "tools/call", {"name": "connect-command"})
            assert reply["result"]["isError"] is True and endpoint.calls == ["tools/call"], reply
