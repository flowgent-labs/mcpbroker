use mcpbroker_api::openapi;

#[test]
fn imported_openapi_versions_preserve_native_tool_identity() {
    for document in [
        include_str!("../../../use-cases/autonomy-troubleshooting-operations/deploy/mock-business-customer-api-service/config/openapi2.yaml"),
        include_str!("../../../use-cases/autonomy-troubleshooting-operations/deploy/mock-business-customer-api-service/config/openapi3.yaml"),
    ] {
        let imported = openapi::import(document, None).expect("import OpenAPI");
        assert_eq!(imported.tools.len(), 2);
        let ping = imported
            .tools
            .iter()
            .find(|tool| tool.tool.name == "GetPing")
            .expect("ping tool");
        let customer = imported
            .tools
            .iter()
            .find(|tool| tool.tool.name == "GetCustomerConfiguration")
            .expect("customer configuration tool");
        assert_eq!(ping.parameters[0].name, "tag");
        assert_eq!(ping.tool.input_schema["properties"]["tag"]["type"], "array");
        assert_eq!(
            customer.tool.input_schema["properties"]["customerId"]["type"],
            "string"
        );
        assert_eq!(customer.tool.input_schema["required"][0], "customerId");
    }
}
