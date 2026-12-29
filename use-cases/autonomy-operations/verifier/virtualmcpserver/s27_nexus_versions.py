from verifier.context import BaseVerifier, Mcp


class E2ES27NexusClearingClientVersionsVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
        coordinate = {
            "mavenGroupId": "com.example.payments", "mavenArtifactId": "clearing-client",
        }
        artifacts = Mcp.call(context.broker, "find_maven_any_version", coordinate)
        assert artifacts["versions"] == ["2.4.1"], artifacts
        assert artifacts["components"][0]["downloadUrl"] is None, artifacts
        snapshots = Mcp.call(context.broker, "find_maven_any_version", {**coordinate, "repository": "snapshots"})
        assert snapshots["versions"] == ["2.4.2-SNAPSHOT"], snapshots
