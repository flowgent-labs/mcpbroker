import json
import os
from secrets import token_hex
from urllib.parse import urlsplit
from urllib.request import urlopen

from util.canonical_command_vms import CloudCommandVmsVerifier


class E2ES44GcpStorageVerifier(CloudCommandVmsVerifier):
    manifest_name = "gcp-storage"
    prompt = "Preview the deployed manifest and retrieve its Flink JAR from Cloud Storage."
    signing_ref = "GCS_ARTIFACT_KEY"
    payload = b"PK\x00\xfffixture"
    allowed_commands = ("gcloud storage cat", "gcloud storage cp")

    def configure(self, spec):
        credentials = super().configure(spec)
        credentials[self.signing_ref] = token_hex(32)
        return credentials

    def broker_settings(self):
        return {"artifacts": {"directory": "/workspace/.cache/artifacts", "secret_ref": self.signing_ref}}

    def init(self, context):
        super().init(context)
        deployment = self.release.workload(self.manifest_name)
        patch = {"spec": {"template": {"spec": {
            "securityContext": {"runAsUser": os.getuid(), "runAsGroup": os.getgid()},
            "volumes": [{"name": "relay-workspace", "hostPath": {"path": str(self.release.work), "type": "Directory"}}],
            "containers": [{"name": "broker", "volumeMounts": [
                {"name": "relay-workspace", "mountPath": "/workspace", "readOnly": True},
            ]}],
        }}}}
        self.release.cmd("patch", "deployment", deployment, "--type=strategic", "-p", json.dumps(patch))
        self.release.cmd("rollout", "status", f"deployment/{deployment}", "--timeout=90s")
        self.endpoint = self.release.start_forward(f"service/{deployment}", 8081) + "/mcp"

    def execute(self, context):
        preview, artifact = self.run_workflow(context)
        assert preview == {"status": "fixture"}, preview
        assert artifact["stream"] == "stdout" and artifact["size_bytes"] == len(self.payload), artifact
        with urlopen(self.endpoint + "?" + urlsplit(artifact["url"]).query, timeout=10) as response:
            assert response.headers.get_content_type() == "application/octet-stream"
            downloaded = response.read()
        assert downloaded == self.payload, downloaded
        (context.evidence / "downloaded.jar").write_bytes(downloaded)
