"""Create a secret in the Console and verify its API and SQLite representations."""

from base64 import b64encode
from contextlib import ExitStack
import json
import os
from pathlib import Path
from secrets import token_bytes, token_hex
import sqlite3
from tempfile import TemporaryDirectory
from uuid import UUID

from util.docker import Docker
from util.host import Host
from verifiers.context import BaseVerifier, BrowserSession, E2EImagesDefinitions, Http


class E2ES39ConsoleSecretStorageVerifier(BaseVerifier):
    name = "probe-credentials"

    def deploy(self, context):
        self.stack = ExitStack()
        work = Path(self.stack.enter_context(TemporaryDirectory(prefix="mcpbroker-console-secrets-")))
        root = context.root.parents[1]
        binary = Path(os.getenv("MCP_BROKER_BINARY", root / "target/debug/mcpbroker")).resolve(strict=True)
        web = root / "web/dist"
        if not (web / "index.html").is_file():
            web = work / "console"
            container = Docker.run("create", E2EImagesDefinitions.reference("mcpbroker"), text=True).stdout.strip()
            try:
                Docker.run("cp", f"{container}:/opt/mcpbroker/web/dist", web)
            finally:
                Docker.run("rm", container)
        listen = f"127.0.0.1:{Host.available_port()}"
        self.api = f"http://{listen}"
        self.database = work / "api.sqlite"
        config = work / "config.json"
        config.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "storage": {"sqlite": {"url": f"sqlite://{self.database}"}},
            "broker": {"import_manifests_on_start": False, "web_root": str(web)},
        }))
        self.stack.enter_context(Host.broker(binary, config, "api", context.evidence,
                                            {"BROKER__MASTER_KEY": b64encode(token_bytes(32)).decode()}, cwd=work))
        Http.wait(self.api + "/healthz")

    def execute(self, context):
        values = {"PROBE_TOKEN": f"session={token_hex(24)}",
                  "BROKER__ALLOWED_ORIGINS__0": "https://workload-console.example.test"}
        with BrowserSession.page() as page:
            page.goto(self.api + "/console/secrets")
            page.get_by_label("Secret name").fill(self.name)
            for index, (key, value) in enumerate(values.items()):
                if index:
                    page.get_by_role("button", name="Add variable").click()
                page.get_by_label("Variable name").nth(index).fill(key)
                page.get_by_label("Value", exact=True).nth(index).fill(value)
            with page.expect_response(lambda response: response.url.endswith("/api/secrets")
                                      and response.request.method == "POST") as created:
                page.get_by_role("button", name="Create", exact=True).click()
            assert created.value.status == 201, created.value.status
            page.get_by_role("cell", name=self.name).wait_for()
        public = json.dumps(Http.request(self.api + "/api/secrets"))
        assert self.name in public and all(value not in public for value in values.values())
        with sqlite3.connect(self.database) as db:
            identifier, status = db.execute("SELECT id, status FROM vms_secrets WHERE name = ?", (self.name,)).fetchone()
            rows = dict(db.execute("SELECT key, value_encrypted FROM vms_secret_kv WHERE secret_id = ?", (identifier,)))
        assert status == "active" and UUID(bytes=identifier).version == 7
        assert rows.keys() == values.keys()
        assert all(isinstance(rows[key], bytes) and value.encode() not in rows[key] for key, value in values.items())
        (context.evidence / "console-secret-storage.json").write_text(json.dumps({
            "name": self.name, "status": status, "keys": sorted(rows), "encrypted_at_rest": True,
        }, indent=2) + "\n")

    def close(self):
        if hasattr(self, "stack"):
            self.stack.close()
