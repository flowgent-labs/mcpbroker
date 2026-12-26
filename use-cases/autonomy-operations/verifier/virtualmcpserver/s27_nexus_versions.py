from util.context import BaseVerifier, Mcp


class E2ES27NexusClearingClientVersionsVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
        artifacts = Mcp.call(context.broker, "find_maven_any_version", {
            "mavenGroupId": "com.example.payments", "mavenArtifactId": "clearing-client",
        })
        assert artifacts["versions"] == ["2.4.1"], artifacts
        assert artifacts["components"][0]["downloadUrl"] is None, artifacts
