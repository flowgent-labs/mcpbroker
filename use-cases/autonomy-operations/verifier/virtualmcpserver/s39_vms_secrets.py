"""Verify encrypted console secrets and single-file delivery in each Broker runtime."""

from base64 import b64encode
from contextlib import contextmanager, suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from secrets import token_bytes, token_hex
import sqlite3
import subprocess
from threading import Thread
from urllib.request import Request, urlopen
from uuid import uuid4

from verifier.context import BaseVerifier, BrowserSession, E2EImagesDefinitions, Http
from util.docker import Docker
from util.host import Host
from util.kubernetes import Kubernetes, ScenarioRelease


from util.backend_catalog import BackendCatalog


class ProtectedEndpoint(BaseHTTPRequestHandler):
    def do_GET(self):
        accepted = self.path == "/probe" and self.headers.get("Cookie") == self.server.cookie
        self.send_response(200 if accepted else 401)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"authorized": accepted}).encode())

    def log_message(self, *_args):
        pass


class E2ES39VmsSecretsVerifier(BaseVerifier):
    reference = "probe-credentials"
    origin = "https://workload-console.example.test"

    def deploy(self, context):
        root = context.root.parents[1]
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", root / "target/debug/mcpbroker")).resolve(strict=True)
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.namespace = f"mcpbroker-secrets-{uuid4().hex[:8]}"
        self.release.open()
        self.image = E2EImagesDefinitions.reference("mcpbroker")
        self.release.upload_image(self.image)
        web_root = root / "web/dist"
        if not (web_root / "index.html").is_file():
            web_root = self.release.work / "console"
            container = Docker.run("create", self.image, text=True).stdout.strip()
            try:
                Docker.run("cp", f"{container}:/opt/mcpbroker/web/dist", web_root)
            finally:
                Docker.run("rm", container)
        self.prefix = self.release.namespace
        self.created = []
        self.token = token_hex(24)
        self.mount = self.release.work / "mount" / f"{self.reference}.env"
        self.database = self.release.work / "api.sqlite"
        schemas = self.release.work / "openapi"
        schemas.mkdir()
        (schemas / "credential-probe.json").write_text(json.dumps({
            "openapi": "3.0.3", "info": {"title": "Credential probe", "version": "1"},
            "paths": {"/probe": {"get": {"operationId": "get_probe",
                                         "responses": {"200": {"description": "Authenticated"}}}}},
        }))
        upstream = self.release.stack.enter_context(ThreadingHTTPServer(("0.0.0.0", 0), ProtectedEndpoint))
        upstream.cookie = f"session={self.token}"
        Thread(target=upstream.serve_forever, daemon=True).start()
        self.release.stack.callback(upstream.shutdown)
        self.upstream_port = upstream.server_port
        if Kubernetes.context == "colima":
            self.node_host = subprocess.check_output(
                ["colima", "-p", "default", "ssh", "--", "getent", "ahostsv4", "host.lima.internal"],
                text=True, timeout=15,
            ).split()[0]
        else:
            nodes = json.loads(Kubernetes.run("get", "nodes", "-o", "json"))["items"]
            self.node_host = next(address["address"] for address in nodes[0]["status"]["addresses"]
                                  if address["type"] == "InternalIP")
        api_port = Host.available_port()
        self.api = f"http://127.0.0.1:{api_port}"
        config = self.release.work / "config.json"
        self.api_config = {
            "server": {"api": {"bind": f"127.0.0.1:{api_port}", "write_timeout": "320s"}},
            "storage": {"sqlite": {"url": f"sqlite://{self.database}"}},
            "controller": {"namespace": self.release.namespace, "watch_namespaces": [self.release.namespace],
                           "api_url": self.api, "request_timeout_seconds": 330,
                           "health": {"bind": f"127.0.0.1:{Host.available_port()}"},
                           "reconcile": {"resync_interval": "3s", "startup_timeout_seconds": 300}},
            "broker": {
                "import_manifests_on_start": False, "web_root": str(web_root),
                "secret_dir": str(self.mount.parent), "manifests_dir": str(schemas),
                "deploy": {"mode": "kubernetes", "docker": {"image": self.image},
                           "kubernetes": {"image": self.image, "ingress": "none",
                                          "kube_auth": Kubernetes.kubeconfig(), "workload_prefix": self.prefix}},
            },
        }
        config.write_text(json.dumps(self.api_config))
        self.environment = {key: value for key, value in os.environ.items()
                            if not key.startswith(("MCPBROKER__", "BROKER__"))}
        self.environment["BROKER__MASTER_KEY"] = b64encode(token_bytes(32)).decode()
        for role, port in (("api", api_port), ("controller", None)):
            log = self.release.stack.enter_context((context.evidence / f"{role}.log").open("w"))
            self.release.stack.enter_context(Host.service(
                [self.binary, "-c", config, role], port, cwd=self.release.work, env=self.environment, log=log,
            ))

    def init(self, context):
        with BrowserSession.page() as page:
            page.goto(self.api + "/console/secrets")
            page.get_by_label("Secret name").fill(self.reference)
            page.get_by_label("Variable name").fill("PROBE_TOKEN")
            page.get_by_label("Value", exact=True).fill(f"session={self.token}")
            page.get_by_role("button", name="Add variable").click()
            page.get_by_label("Variable name").nth(1).fill("BROKER__ALLOWED_ORIGINS__0")
            page.get_by_label("Value", exact=True).nth(1).fill(self.origin)
            with page.expect_response(lambda response: response.url.endswith("/api/secrets")
                                      and response.request.method == "POST") as created:
                page.get_by_role("button", name="Create", exact=True).click()
            assert created.value.status == 201, created.value.text()
            page.get_by_role("cell", name=self.reference).wait_for()
        assert self.token not in json.dumps(Http.request(self.api + "/api/secrets"))
        with sqlite3.connect(self.database) as db:
            envelope, = db.execute("SELECT value_encrypted FROM vms_secret_kv WHERE key = 'PROBE_TOKEN'").fetchone()
            assert self.token.encode() not in envelope

    def manifest(self, name, host):
        return {"apiVersion": "mcpbroker.io/v1", "kind": "VirtualMCPServer", "metadata": {"name": name},
                "spec": {"secretRef": self.reference, "backends": BackendCatalog.from_services([
                    {"name": "default", "kind": "api",
                     "api": {"endpoint": f"http://{host}:{self.upstream_port}",
                             "openapiRef": "credential-probe"},
                     "auth": {"static": {"tokenRef": "PROBE_TOKEN", "header": "Cookie"}}}
                ])}}

    def execute(self, context):
        for mode, host in (("host", "127.0.0.1"), ("docker", self.node_host)):
            with self.deployment_api(mode, context) as api:
                name = self.prefix + "-" + mode
                record = Http.request(api + "/api/servers", self.manifest(name, host), expected=201)
                try:
                    assert record["native_tools"] == 1, record
                    self.verify(record["endpoint"])
                    if mode == "docker":
                        mounts = json.loads(Docker.run("inspect", "mcpbroker-" + name,
                                                       "--format", "{{json .Mounts}}", text=True).stdout)
                        assert any(mount["Destination"] == str(self.mount) and not mount["RW"] for mount in mounts), mounts
                    else:
                        assert "PROBE_TOKEN=" in self.mount.read_text()
                finally:
                    Http.request(f"{api}/api/servers/{name}", method="DELETE", expected=204)
        name = "probe"
        workload = f"{self.prefix}-{name}"
        self.release.apply(self.manifest(name, self.node_host))
        try:
            self.release.cmd("wait", "--for=condition=Ready", f"virtualmcpserver/{name}",
                             "--timeout=350s", timeout=360)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            for file, command in (("events", ("get", "events", "--sort-by=.lastTimestamp")),
                                  ("broker", ("logs", f"deployment/{workload}", "--tail=40"))):
                with suppress(subprocess.CalledProcessError, subprocess.TimeoutExpired):
                    (context.evidence / f"{file}.log").write_text(self.release.cmd(*command, timeout=10))
            raise
        deployment = json.loads(self.release.cmd("get", "deployment", workload, "-o", "json"))["spec"]["template"]["spec"]
        volume = next(volume for volume in deployment["volumes"] if volume["name"] == "credentials")
        assert volume["secret"]["items"] == [{"key": "credentials.env", "path": "credentials.env"}], volume
        mount = next(mount for mount in deployment["containers"][0]["volumeMounts"] if mount["name"] == "credentials")
        assert mount["readOnly"] and mount["subPath"] == "credentials.env" and mount["mountPath"] == str(self.mount), mount
        keys = self.release.cmd("get", "secret", volume["secret"]["secretName"],
                                "-o", 'go-template={{range $key,$unused := .data}}{{$key}}{{end}}')
        assert keys == "credentials.env", keys
        assert Http.request(f"{self.api}/api/servers/{name}")["native_tools"] == 1
        self.verify(self.release.start_forward(f"deployment/{workload}", 8081) + "/mcp")
        (context.evidence / "secret-delivery.json").write_text(json.dumps({
            "console_created": True, "encrypted_at_rest": True, "credential_effective": ["host", "docker", "kubernetes"],
            "dotenv_array_override": True, "mount": str(self.mount),
        }, indent=2))

    @contextmanager
    def deployment_api(self, mode, context):
        port = Host.available_port()
        env = {**self.environment, "SERVER__API__BIND": f"127.0.0.1:{port}", "BROKER__DEPLOY__MODE": mode}
        if mode == "docker":
            env["DOCKER_HOST"] = Docker.socket()
        with (context.evidence / f"api-{mode}.log").open("w") as log:
            with Host.service([self.binary, "--config", self.release.work / "config.json", "api"],
                              port, cwd=self.release.work, env=env, log=log):
                yield f"http://127.0.0.1:{port}"

    def verify(self, endpoint):
        wire = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": {"name": "get_probe", "arguments": {}}}).encode()
        request = Request(endpoint, data=wire, headers={"Origin": self.origin, "Content-Type": "application/json"})
        with urlopen(request, timeout=20) as reply:
            response = json.load(reply)["result"]
        assert not response.get("isError") and json.loads(response["content"][0]["text"]) == {"authorized": True}, response

    def close(self):
        if hasattr(self, "release"):
            for name in getattr(self, "created", []):
                with suppress(OSError, AssertionError):
                    Http.request(f"{self.api}/api/servers/{name}", method="DELETE", expected=204)
            self.release.close()
