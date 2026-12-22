from verify import http


def console_artifacts(context):
    origin = context.api.removesuffix("/api")
    index = http(origin + "/")
    assert '<div id="root">' in index, "console index is missing"
    entry = http(origin + "/assets/mcp-broker-remoteEntry.js")
    assert isinstance(entry, str) and "export" in entry, "federation entry did not serve JavaScript"
