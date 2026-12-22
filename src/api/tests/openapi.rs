use mcp_broker_api::openapi;

#[test]
fn imported_openapi_versions_preserve_native_tool_identity() {
    for document in [
        include_str!("../../../use-cases/sonarqube-mcp/deploy/mock-upstream/openapi2.yaml"),
        include_str!("../../../use-cases/sonarqube-mcp/deploy/mock-upstream/openapi3.yaml"),
    ] {
        let imported = openapi::import(document, None).expect("import OpenAPI");
        assert_eq!(imported.tools.len(), 1);
        assert_eq!(imported.tools[0].tool.name, "GetPing");
        assert_eq!(imported.tools[0].parameters[0].name, "tag");
        assert_eq!(
            imported.tools[0].tool.input_schema["properties"]["tag"]["type"],
            "array"
        );
    }
}
