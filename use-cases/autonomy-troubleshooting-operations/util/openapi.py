"""Read the OpenAPI documents owned by the mock upstream service."""


def fixture_schema(root, version):
    path = root / "deploy" / "mock-business-customer-api-service" / "config"
    return (path / f"openapi{version}.yaml").read_text()
