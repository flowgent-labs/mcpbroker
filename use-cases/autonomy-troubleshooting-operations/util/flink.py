from base64 import b64encode
from util.context import BaseVerifier


class FlinkVerifier(BaseVerifier):
    @classmethod
    def apply_input(cls, manifest):
        return {"name": "k8s_flink_deployment_apply", "arguments": {
            "manifest_stdin_base64": cls.encode_manifest(manifest),
        }}

    @staticmethod
    def encode_manifest(manifest):
        return b64encode(manifest.encode()).decode("ascii")
