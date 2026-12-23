"""Run matching MCP requests against MCPFather and the Rust broker, then mix relay peers."""

import argparse
import base64
import contextlib
import json
import os
from pathlib import Path
import socket
import subprocess
import threading
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from uuid import uuid4

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORK = None
BROKER = None

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        request = urllib.parse.urlsplit(self.path)
        if request.path.endswith("/search"):
            val = {"project": urllib.parse.parse_qs(request.query)["project"][0], "issues": [
                {"key": "A", "severity": "MAJOR"}, {"key": "B", "severity": "MINOR"},
            ]}
        else:
            key = request.path.rsplit("/", 1)[1]
            val = {"key": key, "snippet": "line-" + key}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(val).encode())


def fixture(port):
    source = ROOT / "use-cases/sonarqube-mcp/deploy/sonarqube-mcp/manifest.yaml"
    manifest = yaml.safe_load(source.read_text())
    manifest["spec"]["upstream"] = {"default": {"endpoint": f"http://127.0.0.1:{port}"}}
    rust = WORK / "rust-manifest.yaml"
    rust.write_text(yaml.safe_dump(manifest))
    tools = manifest["spec"]["virtualTools"]
    for tool in tools:
        tool["input_schema"] = tool.pop("inputSchema")
    go = {
        "server": {"auth": {"oidc": {"enabled": False}}},
        "mgmt": {"enabled": False},
        "upstream": manifest["spec"]["upstream"],
        "middleware": manifest["spec"].get("middleware", {}),
        "native_tools": {"expose": {"register_all_tools_by_default": False, "includes": ["GetIssuesSearch", "GetSourcesIssueSnippets"]}},
        "virtual_tools": tools,
    }
    home = WORK / "home"
    cfg = home / ".reference" / "config.yaml"
    cfg.parent.mkdir(parents=True, exist_ok=True)
    cfg.write_text(yaml.safe_dump(go))
    return home, rust


def openapi_reference():
    manifest = yaml.safe_load((ROOT / "use-cases/sonarqube-mcp/deploy/sonarqube-mcp/manifest.yaml").read_text())
    paths = {}
    for tool in manifest["spec"]["nativeTools"]:
        schema = tool["inputSchema"]
        parameters = [
            {**parameter, "required": parameter["name"] in schema.get("required", []),
             "schema": schema["properties"][parameter["name"]]}
            for parameter in tool["parameters"]
        ]
        paths[tool["path"]] = {tool["method"].lower(): {
            "operationId": tool["name"], "parameters": parameters,
            "responses": {"200": {"description": "Fixture result", "content": {"application/json": {"schema": {"type": "object"}}}}},
        }}
    return {"openapi": "3.0.3", "info": {"title": "Regression", "version": "1"},
            "servers": [{"url": "http://127.0.0.1:18690"}], "paths": paths}


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


@contextlib.contextmanager
def service(args, address=None, env=None, cwd=None):
    proc = subprocess.Popen(args, env=env, cwd=cwd, stdout=subprocess.DEVNULL, stderr=None)
    try:
        if address is not None:
            for _ in range(200):
                try:
                    with socket.create_connection(("127.0.0.1", address), timeout=.2):
                        break
                except OSError:
                    assert proc.poll() is None, args
                    time.sleep(.05)
            else:
                raise RuntimeError("service readiness timed out")
        yield
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


SESSIONS = {}


def rpc(port, request, endpoint="/mcp", expected=200):
    req = urllib.request.Request(f"http://127.0.0.1:{port}{endpoint}", data=json.dumps(request).encode(),
        headers={"Content-Type":"application/json", "Accept":"application/json, text/event-stream"})
    if port in SESSIONS:
        req.add_header("Mcp-Session-Id", SESSIONS[port])
    try:
        response = urllib.request.urlopen(req, timeout=25)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        assert response.status == expected, (request, response.status, response.read())
        if session := response.headers.get("Mcp-Session-Id"):
            SESSIONS[port] = session
        body = response.read().decode()
        if not body:
            return None
        if response.headers["Content-Type"].startswith("text/event-stream"):
            body = next(line.removeprefix("data: ") for line in body.splitlines() if line.startswith("data: "))
        return json.loads(body)


def request(method, params=None, rpc_id="fixture"):
    return {"jsonrpc":"2.0","method":method,"id":rpc_id,"params":params or {}}


def tool_value(response):
    assert "error" not in response and not response["result"].get("isError"), response
    return json.loads(response["result"]["content"][0]["text"])


def mcp_compare():
    upstream = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    home, manifest = fixture(upstream.server_port)
    go_port, rust_port = port(), port()
    rust_cfg = WORK / "broker.yaml"
    rust_cfg.write_text(yaml.safe_dump({"server":{"broker":{"bind":f"127.0.0.1:{rust_port}"}},"broker":{"virtual_mcp_server":{"name":"sonarqube-mcp","manifest":str(manifest)}}}))
    with service([WORK/"mcp-go", "--transport", "http", "--port", str(go_port), "-v", "0"], go_port, {**os.environ,"HOME":str(home)}, WORK/"reference"), service([BROKER,"-c",rust_cfg,"broker"],rust_port):
        calls = [
            request("tools/call", {"name":"GetIssuesSearch","arguments":{"project":"qa"}}),
            request("tools/call", {"name":"get_overall_issues","arguments":{"project":"qa","concurrency":2}}),
            request("tools/call", {"name":"get_overall_issues","arguments":{}}),
        ]
        init = request("initialize", {"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}})
        for endpoint in (go_port, rust_port):
            reply = rpc(endpoint, init)
            assert reply["result"]["protocolVersion"] == "2025-03-26", reply
            rpc(endpoint, {"jsonrpc":"2.0","method":"notifications/initialized"}, expected=202)
        for call in calls:
            go_reply = rpc(go_port, call)
            rust_reply = rpc(rust_port, call)
            assert go_reply["id"] == rust_reply["id"] == call["id"]
            assert tool_value(go_reply) == tool_value(rust_reply), (go_reply, rust_reply)
            print("MATCH", call["params"], flush=True)
    upstream.shutdown()


@contextlib.contextmanager
def container_proxy(image, config, project, address, rust):
    # The source proxy requires the VM mount at /workspace.
    name = f"mcpbroker-replay-{uuid4().hex[:10]}"
    executable = "/usr/local/bin/mcp-broker" if rust else "/relay-go-proxy"
    extra = [] if rust else ["--volume", f"{WORK / 'relay-go-proxy'}:{executable}:ro"]
    arguments = ["-c", "/relay-config.yaml", "relay", "--bridge"] if rust else ["-config", "/relay-config.yaml"]
    command = [
        "docker", "run", "--rm", "--pull=never", "--name", name,
        "--user", f"{os.getuid()}:{os.getgid()}",
        "--publish", f"127.0.0.1:{address}:8080",
        "--volume", f"{project}:/workspace",
        "--volume", f"{config}:/relay-config.yaml:ro",
        *extra, "--entrypoint", executable, image, *arguments,
    ]
    try:
        with service(command, address):
            endpoint = f"http://127.0.0.1:{address}/"
            for _ in range(100):
                try:
                    with urllib.request.urlopen(endpoint, timeout=.5):
                        break
                except urllib.error.HTTPError as error:
                    error.close()
                    break
                except OSError:
                    time.sleep(.1)
            else:
                raise TimeoutError("relay proxy did not accept HTTP")
            yield
    finally:
        subprocess.run(["docker", "stop", "--time", "2", name], capture_output=True)


def relay_compare(image):
    outcomes = []
    for server_rust, proxy_rust in [(False, False), (True, True), (True, False), (False, True)]:
        address = port()
        with tempfile.TemporaryDirectory(dir=WORK) as temp:
            directory = Path(temp)
            project = directory / "project"
            queue = project / ".cache"
            project.mkdir()
            relay_config = directory / "relay.json"
            mailbox = {
                "mbox_vm_path": "/workspace/.cache",
                "mbox_host_path": str(queue),
                "poll_interval": "30ms",
            }
            relayer = {
                "transport": {"type": "file", "file": mailbox},
                "backends": {"command-exec": {
                    "kind": "command",
                    "permissions": {"allow": ["Bash(/bin/echo fixture)", "Bash(/bin/cat)"]},
                }},
            }
            config = {"relayer": relayer, "bridge": {"listen": "0.0.0.0:8080", "timeout": "12s"}}
            relay_config.write_text(json.dumps(config))
            if server_rust:
                # The Rust host requires a separate, explicit stdin opt-in.
                relayer["backends"]["command-exec"]["stdin"] = {"/bin/cat": {"kind": "raw"}}
                rust_server = directory / "relay-rust.json"
                rust_server.write_text(json.dumps(config))
                server = [BROKER, "-c", rust_server, "relay", "--server"]
            else:
                server = [WORK / "relay-go-server", "-config", relay_config]
            with service(server, cwd=project), container_proxy(image, relay_config, project, address, proxy_rust):
                def run_command(executable, params, rpc_id):
                    call = {"name": f"command-exec__{executable}", "arguments": params}
                    return rpc(address, request("tools/call", call, rpc_id), endpoint="/")

                params = {"shell": "bash", "command": "/bin/echo", "args": ["fixture"]}
                reply = run_command("echo", params, 4.25)
                assert reply["id"] == 4.25 and reply["jsonrpc"] == "2.0", reply
                assert "error" not in reply, reply
                result = reply["result"]["structuredContent"]
                outcomes.append((result["stdout"].strip(), result["stderr"], result["exit_code"],
                                 result["artifact"]["line_count"], result["artifact"]["size_bytes"]))
                artifact = Path(result["artifact"]["host_path"])
                assert artifact.read_text() == "fixture\n", artifact
                params["output"] = {"mode": "file", "stream": "stdout", "path": "sample.bin"}
                binary = run_command("echo", params, "file")["result"]["structuredContent"]
                assert binary["artifact"]["stream"] == "stdout"
                assert Path(binary["artifact"]["host_path"]).read_bytes() == b"fixture\n"
                payload = b"fixture stdin\n"
                stdin = {
                    "shell": "bash", "command": "/bin/cat", "args": [],
                    "stdin_base64": base64.b64encode(payload).decode("ascii"),
                    "output": {"mode": "file", "stream": "stdout"},
                }
                artifact = run_command("cat", stdin, "stdin")["result"]["structuredContent"]["artifact"]
                assert artifact["stream"] == "stdout"
                assert Path(artifact["host_path"]).read_bytes() == payload
                for filename in ("app.log", "app.out"):
                    with (queue / filename).open("rb") as stream:
                        assert stream.readline().startswith(b'"mcp-relay-aes-cbc-hs512-v2:')
                print("MATCH encrypted mailbox", "rust" if server_rust else "go",
                      "rust" if proxy_rust else "go", flush=True)
    assert all(item == outcomes[0] for item in outcomes), outcomes


def default_checkout(name):
    direct = Path.home() / name
    return direct if direct.is_dir() else ROOT.parent / name


def main():
    global WORK, BROKER
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mcpfather", type=Path, default=default_checkout("mcpfather"))
    parser.add_argument("--mcp-relay", type=Path, default=default_checkout("mcp-relay"))
    parser.add_argument("--broker", type=Path, default=ROOT / "target/debug/mcp-broker")
    parser.add_argument("--relay-image", default=os.getenv("MCP_BROKER_IMAGE", "mcp-broker:local"))
    arguments = parser.parse_args()
    BROKER = arguments.broker.resolve(strict=True)
    platform = subprocess.check_output(
        ["docker", "image", "inspect", "--format", "{{.Architecture}}", arguments.relay_image], text=True,
    ).strip()
    with tempfile.TemporaryDirectory(prefix="mcp-broker-replay-", dir=ROOT / "target") as temp:
        WORK = Path(temp)
        subprocess.run(["go", "build", "-o", WORK / "mcpfather", "./cmd/mcpfather"],
                       cwd=arguments.mcpfather, check=True)
        spec = WORK / "openapi.yaml"
        spec.write_text(yaml.safe_dump(openapi_reference()))
        subprocess.run([WORK / "mcpfather", "-i", spec, "-o", WORK / "reference"], check=True)
        subprocess.run(["go", "build", "-mod=mod", "-o", WORK / "mcp-go", "."],
                       cwd=WORK / "reference", check=True)
        for role in ("proxy", "server"):
            env = None if role == "server" else {**os.environ, "GOOS": "linux", "GOARCH": platform, "CGO_ENABLED": "0"}
            subprocess.run(["go", "build", "-p", "2", "-o", WORK / f"relay-go-{role}", f"./pkg/{role}"],
                           cwd=arguments.mcp_relay, env=env, check=True)
        mcp_compare()
        relay_compare(arguments.relay_image)


if __name__ == "__main__":
    main()
