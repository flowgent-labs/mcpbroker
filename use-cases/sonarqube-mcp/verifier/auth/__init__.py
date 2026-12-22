from verify import management_oidc, http


def upstream_oidc(context):
    from verify import call

    http(context.upstream + "/api/issues/search", expected=401)
    result = call(context.broker, "GetIssuesSearch", {"project": "demo"})
    assert result["project"] == "demo" and len(result["issues"]) == 2, result
