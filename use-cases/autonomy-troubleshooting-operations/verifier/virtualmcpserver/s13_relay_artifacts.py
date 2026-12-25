from util.artifact import artifact_path
from util.verify import rpc
from util.context import BaseVerifier


class E2ES13RelayStdioArtifactOffsetsVerifier(BaseVerifier):
    def execute(self, context):
        def invoke(arguments):
            return rpc(context.relay, "tools/call", {"name": "cloud-command__gcloud", "arguments": arguments})

        result = invoke({"shell": "bash", "command": "gcloud", "args": ["version"]})["result"]["structuredContent"]
        assert result["stdout"].strip() == "fixture gcloud", result
        assert result["stderr"].strip() == "fixture stderr", result
        path = artifact_path(context.workspace, result["artifact"])
        assert set(path.read_text().splitlines()) == {"fixture gcloud", "fixture stderr"}
        mailbox = context.workspace / ".cache"
        for name in ("app.idx", "app.out.idx"):
            assert int((mailbox / name).read_text()) > 0
        for name in ("app.log", "app.out"):
            with (mailbox / name).open("rb") as stream:
                assert stream.readline().startswith(b'"mcp-relay-aes-cbc-hs512-v2:')
        assert (mailbox / ".git/objects/k/relay.queue-key").is_file()

        payload = {
            "shell": "bash", "command": "gcloud", "args": ["version"],
            "output": {"mode": "file", "stream": "stdout", "path": "fixture.bin"},
        }
        stdout = invoke(payload)["result"]["structuredContent"]
        assert stdout["stderr"].strip() == "fixture stderr" and stdout["artifact"]["stream"] == "stdout", stdout
        assert artifact_path(context.workspace, stdout["artifact"]).read_bytes() == b"fixture gcloud\n"
        payload["output"]["max_bytes"] = 2
        refused = invoke(payload)["error"]["data"]
        assert refused["reason"] == "artifact_too_large" and "artifact" not in refused, refused
