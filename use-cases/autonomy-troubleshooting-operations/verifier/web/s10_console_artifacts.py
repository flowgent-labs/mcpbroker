from util.verify import http
from util.context import BaseVerifier


class E2ES10ConsoleArtifactsVerifier(BaseVerifier):
    def execute(self, context):
        origin = context.api.removesuffix("/api")
        index = http(origin + "/")
        assert '<div id="root">' in index, "console index is missing"
        entry = http(origin + "/assets/mcpbroker-remoteEntry.js")
        assert isinstance(entry, str) and "export" in entry, "federation entry did not serve JavaScript"
