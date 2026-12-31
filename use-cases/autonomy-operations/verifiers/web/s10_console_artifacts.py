from verifiers.context import BaseVerifier, Http


class E2ES10ConsoleArtifactsVerifier(BaseVerifier):
    def execute(self, context):
        origin = context.api.removesuffix("/api")
        index = Http.request(origin + "/")
        assert '<div id="root">' in index, "console index is missing"
        entry = Http.request(origin + "/assets/mcpbroker-remoteEntry.js")
        assert isinstance(entry, str) and "export" in entry, "federation entry did not serve JavaScript"
