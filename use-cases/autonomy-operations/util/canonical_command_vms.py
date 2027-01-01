"""Run sample command tools through a scoped PSK FILE Relay."""

import json
import os
from pathlib import Path
from secrets import token_hex
import shutil

from util.canonical_vms import CanonicalVmsVerifier
from util.file_relay_evidence import FileRelayEvidence
from util.host import Host
from util.relay import FileRelayBridge, RelayManifest


class CommandVmsVerifier(CanonicalVmsVerifier):
    command_environment = {}

    def deploy(self, context):
        super().deploy(context)
        self.release.upload_image(self.image)
        self.psk = token_hex(32)
        self.mailbox = self.release.work / ".cache"
        self.mailbox.mkdir()
        self.bridge = FileRelayBridge.deploy(self.release, self.image, self.mailbox, "/workspace/.cache",
                                             self.psk, self.manifest_name)

    def configure(self, spec):
        relay, profile = FileRelayEvidence.require_psk({"spec": spec})
        relay["tunnel"]["endpoint"] = self.bridge
        self.relay_environment = {**os.environ, "relay-file-psk": self.psk, **self.command_environment}
        policy = self.command_policy(spec)
        self.relay_config = self.release.work / "relay.yaml"
        relay_manifest = RelayManifest.file(self.relay_config, "file:///workspace/.cache")
        self.relay_config.write_text(json.dumps({"relayer": {
            "bridge": {"poll_interval": "25ms"},
            "backends": [{"name": "command-exec", "kind": "command", **policy}],
        }}))
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", self.context.root.parents[1] / "target/debug/mcpbroker"))
        relay_log = self.release.stack.enter_context((self.context.evidence / "file-relay-server.log").open("w"))
        self.release.stack.enter_context(Host.service(
            [self.binary, "-c", self.relay_config, "relay", "--server", "-f", relay_manifest,
             "--mailbox-path", self.mailbox], env=self.relay_environment, cwd=self.release.work, log=relay_log,
        ))
        return {profile["pskSecretRef"]: self.psk}

    def command_policy(self, spec):
        raise NotImplementedError

    def run_workflow(self, context, *, variables=None):
        responses = super().run_workflow(context, variables=variables)
        self.step("Decode the Relay requests and responses with the configured PSK", FileRelayEvidence.capture,
                  self.binary, self.relay_config, self.mailbox, self.relay_environment, context.evidence)
        return responses


class CloudCommandVmsVerifier(CommandVmsVerifier):
    allowed_commands = ()

    def command_policy(self, spec):
        fixture = self.context.root / "deploy/mcpbroker-relay-server/config/gcloud"
        shutil.copy2(fixture, self.release.work / "gcloud")
        self.relay_environment["PATH"] = str(self.release.work) + os.pathsep + self.relay_environment["PATH"]
        return {"permissions": {"allow": [f"Bash({command} *)" for command in self.allowed_commands]}}


class CloudSqlVmsVerifier(CloudCommandVmsVerifier):
    allowed_commands = ("gcloud alpha bq query",)

    def configure(self, spec):
        if self.manifest_name == "gcp-bq-query":
            dataset = spec["virtualTools"][0]["inputSchema"]["properties"]["dataset"]
            dataset["enum"] = [f"e2e_autonomy_operations_gcp_diagnostics_{stage}" for stage in ("dev", "sit", "uat")]
        return super().configure(spec)

    def execute(self, context):
        metadata, rows = self.run_workflow(context)
        for response in (metadata, rows):
            result, = response
            assert result["diagnostic"] == "fixture", result
            assert result["project_id"] == "xxx-12345-platdev" and result["location"] == "europe-west2", result
            assert result["account"] == "mcp-reader@xxx-12345-platdev.iam.gserviceaccount.com", result
        assert "LIMIT 5" in rows[0]["query"] and "version_id" in rows[0]["query"], rows
