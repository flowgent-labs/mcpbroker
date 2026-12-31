import json
from secrets import token_hex
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

from util.canonical_vms import BusinessApiVerifier


class E2ES47NativeFileTransferVerifier(BusinessApiVerifier):
    manifest_name = "native-file-transfer"
    prompt = "Upload the staged customer export, download it again, and verify session privacy."
    signing_ref = "TFS_KEY"
    payload = bytes([0, 1, 127, 128, 255, 10])

    def configure(self, spec):
        credentials = super().configure(spec)
        credentials[self.signing_ref] = token_hex(32)
        return credentials

    def broker_settings(self):
        return {"tfs": {"directory": "/tmp/mcpbroker-tfs", "secret_ref": self.signing_ref, "max_bytes": 32}}

    def execute(self, context):
        request = Request(self.endpoint + "/_/tfs/upload/customer-export.bin", self.payload,
                          {"Content-Type": "application/octet-stream"})
        with urlopen(request, timeout=15) as response:
            assert response.status == 201
            staged = json.load(response)
        upload, artifact, private = self.run_workflow(context, variables={"staged_file": "@" + staged["path"]})
        assert upload["size"] == len(self.payload), upload
        assert artifact["kind"] == "dl.tfs.mcpfather.com/v1" and artifact["size"] == len(self.payload), artifact
        assert private == {"forwarded": False}, private
        origin = self.endpoint.removesuffix("/mcp")
        parsed = urlsplit(artifact["url"])
        with urlopen(f"{origin}{parsed.path}?{parsed.query}", timeout=15) as response:
            downloaded = response.read()
        assert downloaded == self.payload, downloaded
        (context.evidence / "downloaded.bin").write_bytes(downloaded)
