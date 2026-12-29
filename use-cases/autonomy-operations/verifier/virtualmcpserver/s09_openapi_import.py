from verifier.context import BaseVerifier, Http, Mcp


class E2ES09Openapi2PreviewOpenapi3CreateVerifier(BaseVerifier):
    def execute(self, context):
        schema_dir = context.root / "deploy/mock-business-customer-api-service/config"
        token = Http.access_token(context.idp)
        original = {"name": "customer-api-imported", "auth": {"oidc": {"enabled": False}}, "deployment": "host"}
        preview = Http.request(context.api + "/openapi/preview", {**original, "openapi": (schema_dir / "openapi2.yaml").read_text()}, token=token)
        tools = {tool["name"]: tool for tool in preview["spec"]["resolvedNativeTools"]}
        assert tools["get_ping"]["parameters"][0]["explode"] is True, preview
        assert tools["get_customer_configuration"]["inputSchema"]["required"] == ["customerId"], preview
        created = Http.request(context.api + "/servers", {**original, "openapi": (schema_dir / "openapi3.yaml").read_text()}, token=token, expected=201)
        server_url = context.api + "/servers/" + original["name"]
        try:
            assert created["status"] == "ready" and created["source"] == "online", created
            assert Mcp.call(created["endpoint"], "get_ping", {"tag": ["one", "two"]}) == {"pong": True, "query": {"tag": ["one", "two"]}}
            assert Mcp.call(created["endpoint"], "get_customer_configuration", {"customerId": "cust-1001"}) == {
                "customerId": "cust-1001",
                "region": "eu-west-1",
                "settlementCurrency": "EUR",
                "settlementTimeZone": "Europe/Paris",
            }
            Http.request(context.upstream + "/v1/customers/unknown/configuration", expected=404)
            server = Http.request(server_url, token=token)
            assert server["endpoint"] == created["endpoint"], server
        finally:
            Http.request(server_url, method="DELETE", token=token, expected=204)
            Http.request(server_url, token=token, expected=404)
