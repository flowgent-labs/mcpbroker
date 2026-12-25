from util.openapi import fixture_schema
from util.verify import http
from util.context import BaseVerifier


class E2ES09Openapi2PreviewOpenapi3CreateVerifier(BaseVerifier):
    def execute(self, context):
        from util.verify import access_token, call

        token = access_token(context.idp)
        original = {"name": "customer-api-imported", "auth": {"oidc": {"enabled": False}}, "deployment": "host"}
        preview = http(context.api + "/openapi/preview", {**original, "openapi": fixture_schema(context.root, 2)}, token=token)
        tools = {tool["name"]: tool for tool in preview["spec"]["nativeTools"]}
        assert tools["GetPing"]["parameters"][0]["explode"] is True, preview
        assert tools["GetCustomerConfiguration"]["inputSchema"]["required"] == ["customerId"], preview
        created = http(context.api + "/servers", {**original, "openapi": fixture_schema(context.root, 3)}, token=token, expected=201)
        server_url = context.api + "/servers/" + original["name"]
        try:
            assert created["status"] == "ready" and created["source"] == "online", created
            assert call(created["endpoint"], "GetPing", {"tag": ["one", "two"]}) == {"pong": True, "query": {"tag": ["one", "two"]}}
            assert call(created["endpoint"], "GetCustomerConfiguration", {"customerId": "cust-1001"}) == {
                "customerId": "cust-1001",
                "region": "eu-west-1",
                "settlementCurrency": "EUR",
                "settlementTimeZone": "Europe/Paris",
            }
            http(context.upstream + "/v1/customers/unknown/configuration", expected=404)
            server = http(server_url, token=token)
            assert server["endpoint"] == created["endpoint"], server
        finally:
            http(server_url, method="DELETE", token=token, expected=204)
            http(server_url, token=token, expected=404)
