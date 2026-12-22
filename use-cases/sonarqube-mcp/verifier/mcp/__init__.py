from verify import protocol, http


def online_openapi(context):
    from verify import access_token, call

    token = access_token(context.idp)
    case = context.root / "deploy" / "mock-upstream"
    original = {"name": "sonarqube-imported", "auth": {"oidc": {"enabled": False}}, "deployment": "host"}
    preview = http(context.api + "/openapi/preview", {**original, "openapi": (case / "openapi2.yaml").read_text()}, token=token)
    assert preview["spec"]["nativeTools"][0]["name"] == "GetPing", preview
    assert preview["spec"]["nativeTools"][0]["parameters"][0]["explode"] is True, preview
    created = http(context.api + "/servers", {**original, "openapi": (case / "openapi3.yaml").read_text()}, token=token, expected=201)
    try:
        assert created["status"] == "ready" and created["source"] == "online", created
        assert call(created["endpoint"], "GetPing", {"tag": ["one", "two"]}) == {"pong": True, "query": {"tag": ["one", "two"]}}
        server = http(context.api + "/servers/sonarqube-imported", token=token)
        assert server["endpoint"] == created["endpoint"], server
    finally:
        http(context.api + "/servers/sonarqube-imported", method="DELETE", token=token, expected=204)
        http(context.api + "/servers/sonarqube-imported", token=token, expected=404)
