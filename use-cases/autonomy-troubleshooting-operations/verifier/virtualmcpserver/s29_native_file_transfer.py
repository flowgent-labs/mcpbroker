"""Create a native file server through the API and verify its MCP and HTTP contracts."""

import json
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from uuid import UUID

from util.verify import access_token, http, wait
from util.context import BaseVerifier


class E2ES29NativeFileTransferVerifier(BaseVerifier):
    payload = bytes([0, 1, 127, 128, 255, 10])

    def init(self, context):
        manifest = context.root / "deploy/mcpbroker-api/config/manifests/mcpserver/native-file-transfer.v1.virtualmcpserver.yaml"
        self.manifest = manifest.read_bytes()
        name = manifest.name.removesuffix(".v1.virtualmcpserver.yaml")
        self.token = access_token(context.idp)
        self.catalog_url = context.api + "/servers"
        self.apply_headers = {"Content-Type": "application/yaml", "Authorization": "Bearer " + self.token}
        self.resource_url = f"{context.api}/servers/{name}"
        self.created = False
        _, body = self.request(self.catalog_url, self.manifest, headers=self.apply_headers, expected=201)
        row = json.loads(body)
        self.created = True
        assert row["status"] == "ready", row
        self.endpoint = row["endpoint"]
        self.base = self.endpoint.removesuffix("/mcp")
        wait(self.base + "/healthz")

    def execute(self, context):
        headers, initialized = self.rpc("initialize", {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "native-file-verifier", "version": "1"},
        })
        assert initialized["result"]["protocolVersion"] == "2025-11-25", initialized
        self.session = headers["Mcp-Session-Id"]
        assert UUID(self.session).version == 7
        _, listed = self.rpc("tools/list")
        assert {tool["name"] for tool in listed["result"]["tools"]} == {
            "Download", "CheckPrivateSession", "SlowResponse", "Upload",
        }

        upload_path = self.base + "/_/tfs/upload/"
        _, uploaded = self.request(upload_path + "visit-export.bin", self.payload, expected=201)
        staged = json.loads(uploaded)
        result = self.call("Upload", {"file": "@" + staged["path"]})
        assert result == {"session": self.session, "size": len(self.payload)}, result
        self.request(staged["download_url"], expected=404)
        assert self.call("CheckPrivateSession") == {"forwarded": False}

        artifact = self.call("Download")
        assert artifact["kind"] == "dl.tfs.mcpfather.com/v1" and artifact["size"] == len(self.payload), artifact
        for _ in range(2):
            _, body = self.request(artifact["url"])
            assert body == self.payload
        self.request(artifact["url"].split("?")[0], expected=404)
        self.request(upload_path + "oversized.bin", bytes(33), expected=413)
        self.request(self.catalog_url, self.manifest, headers=self.apply_headers, expected=409)

    def close(self):
        if getattr(self, "created", False):
            http(self.resource_url, method="DELETE", token=self.token, expected=204)
            http(self.resource_url, token=self.token, expected=404)

    def call(self, name, arguments=None):
        _, response = self.rpc("tools/call", {"name": name, "arguments": arguments or {}})
        assert "error" not in response and not response["result"].get("isError"), response
        return json.loads(response["result"]["content"][0]["text"])

    def rpc(self, method, params=None):
        headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
        if hasattr(self, "session"):
            headers["Mcp-Session-Id"] = self.session
        data = json.dumps({"jsonrpc": "2.0", "id": method, "method": method, "params": params or {}}).encode()
        response_headers, body = self.request(self.endpoint, data, headers=headers)
        reply = json.loads(body)
        assert reply["id"] == method, reply
        return response_headers, reply

    @staticmethod
    def request(url, data=None, *, headers=None, expected=200):
        message = Request(url, data, headers or {"Content-Type": "application/octet-stream"})
        try:
            response = urlopen(message, timeout=15)
        except HTTPError as error:
            response = error
        with response:
            body = response.read()
            assert response.status == expected, (url, response.status, expected, body)
            return response.headers, body
