from util.verify import call, protocol
from util.context import BaseVerifier


class E2ES27NexusClearingClientVersionsVerifier(BaseVerifier):
    def execute(self, context):
        protocol(context)
        artifacts = call(context.broker, "find_maven_any_version", {
            "mavenGroupId": "com.example.payments", "mavenArtifactId": "clearing-client",
        })
        assert artifacts["versions"] == ["2.4.1"], artifacts
        assert artifacts["components"][0]["downloadUrl"] is None, artifacts
