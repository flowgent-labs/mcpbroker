use mcpbroker_common::{
    config::{Config, StorageProvider},
    model::Manifest,
    openapi::{import, resolve_manifest, SchemaRoot},
    storage::{import_manifests, VirtualServerStore},
};
use serde_json::{json, Value};

fn schema(ids: &[&str]) -> Value {
    let mut doc = json!({"openapi":"3.0.3","paths":{}});
    for (index, id) in ids.iter().enumerate() {
        doc["paths"][format!("/items/{index}")] = json!({"get":{"operationId":id}});
    }
    doc
}

#[test]
fn validates_operation_ids_without_truncation_or_disambiguation() {
    let endpoint = Some("https://example.test");
    let imported = import(
        &schema(&[
            "getIssuesList",
            "-GetHTTPStatus.../ all__ ",
            "checkV2Status",
        ])
        .to_string(),
        endpoint,
    )
    .unwrap();
    assert_eq!(
        imported
            .tools
            .iter()
            .map(|tool| tool.tool.name.as_str())
            .collect::<Vec<_>>(),
        ["check_v2_status", "get_http_status_all", "get_issues_list"]
    );
    let longest = "x".repeat(64);
    assert!(import(&schema(&[&longest]).to_string(), endpoint).is_ok());
    let overlong = "x".repeat(65);
    for id in [&overlong, "---", ""] {
        let err = import(&schema(&[id]).to_string(), endpoint).err().unwrap();
        let message = format!("{err:#}");
        assert!(
            message.contains(&format!("operationId {id:?}")),
            "{message}"
        );
        assert!(
            message.contains(&format!("original length {}", id.len())),
            "{message}"
        );
        assert!(message.contains("64"), "{message}");
    }
    let duplicate = import(
        &schema(&["getIssuesList", "get/issues-list"]).to_string(),
        endpoint,
    )
    .err()
    .unwrap()
    .to_string();
    assert!(duplicate.contains("getIssuesList") && duplicate.contains("get/issues-list"));
}

#[tokio::test]
async fn catalog_persists_resolved_json_and_yaml_groups_and_reuses_them_on_restart() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let schemas = root.join("openapi");
    std::fs::create_dir(&schemas).unwrap();
    let yaml_path = schemas.join("issues.yaml");
    std::fs::write(&yaml_path, "swagger: '2.0'\npaths:\n  /issues:\n    get: {operationId: getIssuesList}\n  /issue:\n    get: {operationId: getIssueDetail}\n").unwrap();
    let json_path = schemas.join("status.json");
    std::fs::write(&json_path, schema(&["HTTPStatus"]).to_string()).unwrap();
    let manifest = r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: catalog-fixture}
spec:
  backends:
    static_services:
      - {name: issues, kind: api, api: {endpoint: 'https://issues.example.test'}}
      - {name: status, kind: api, api: {endpoint: 'https://status.example.test', openapiPath: './openapi/status.json'}}
  nativeTools:
    - backendRef: issues
      openapiPath: ./openapi/issues.yaml
      expose: {includes: [get_issues_list]}
    - backendRef: status
  virtualTools:
    - name: inspect_issue
      pipeline:
        - {id: issue, kind: call, spec: {backendRef: issues, tool: get_issue_detail, args: {}}}
        - {id: done, kind: return, spec: {from: '$issue'}}
"#;
    let manifest_path = root.join("catalog-fixture.yaml");
    std::fs::write(&manifest_path, manifest).unwrap();
    let mut config = Config::default();
    config.storage.sqlite.url = format!("sqlite://{}", root.join("catalog.db").display());
    if let Ok(url) = std::env::var("MCP_BROKER_TEST_POSTGRES_URL") {
        config.storage.provider = StorageProvider::Postgres;
        config.storage.postgres.url = url;
        config.storage.postgres.username = "broker_test".into();
        config.storage.postgres.secret_ref = "MCP_BROKER_TEST_POSTGRES_PASSWORD".into();
    }
    let separator = config.broker.protocol.namespace_separator;
    let store = VirtualServerStore::connect(&config.storage, &config.secrets)
        .await
        .unwrap();
    import_manifests(&store, root, separator).await.unwrap();
    let stored = store.get("catalog-fixture").await.unwrap().unwrap();
    let snapshot = serde_json::to_value(stored.manifest().unwrap()).unwrap();
    let spec = &snapshot["spec"];
    assert_eq!(spec["nativeTools"][1]["backendRef"], "status");
    assert_eq!(
        spec["backends"]["static_services"][0]["api"]["endpoint"],
        "https://issues.example.test"
    );
    assert_eq!(spec["virtualTools"][0]["name"], "inspect_issue");
    assert_eq!(spec["resolvedNativeTools"][0]["name"], "get_issue_detail");
    assert_eq!(spec["resolvedNativeTools"][0]["exposed"], false);
    assert_eq!(spec["resolvedNativeTools"][1]["name"], "get_issues_list");
    assert_eq!(spec["resolvedNativeTools"][2]["name"], "http_status");
    assert_eq!(spec["resolvedNativeTools"][2]["backendRef"], "status");
    drop(store);

    std::fs::remove_file(yaml_path).unwrap();
    std::fs::remove_file(json_path).unwrap();
    let store = VirtualServerStore::connect(&config.storage, &config.secrets)
        .await
        .unwrap();
    import_manifests(&store, &manifest_path, separator)
        .await
        .unwrap();
    let reloaded = store.get("catalog-fixture").await.unwrap().unwrap();
    assert_eq!(stored.id, reloaded.id);
    assert_eq!(stored.updated_at, reloaded.updated_at);
    assert_eq!(
        snapshot,
        serde_json::to_value(reloaded.manifest().unwrap()).unwrap()
    );
}

#[test]
fn resolves_default_and_validates_groups_and_schema_paths() {
    let source = json!({
        "apiVersion":"mcpbroker.io/v1", "kind":"VirtualMCPServer", "metadata":{"name":"example"},
        "spec":{
            "expose":{"excludes":["get_private_item"]},
            "backends":{"tlss":{"relay":{"mode":"NONE"}},"static_services":[
                {"name":"default","kind":"api","api":{"endpoint":"https://api.example.test","openapi":schema(&["GetPrivateItem", "get-public-item"])}},
                {"name":"bridge","kind":"relay","tunnel":{"type":"FILE"},"tlsRef":"relay"}
            ]}
        }
    });
    let work = tempfile::tempdir().unwrap();
    let root = SchemaRoot::Catalog(work.path());
    let mut manifest = Manifest::from_resource(source.clone()).unwrap();
    resolve_manifest(&mut manifest, &root).unwrap();
    assert_eq!(manifest.spec.native_tools.len(), 2);
    assert!(!manifest.spec.native_tools[0].exposed);
    assert_eq!(manifest.spec.native_tools[1].tool.name, "get_public_item");
    assert!(manifest.spec.native_tools[1].exposed);
    assert_eq!(manifest.spec.native_tools[1].backend_ref, "default");

    for (group, message) in [
        (
            json!({"backendRef":"missing"}),
            "must name an HTTP API backend",
        ),
        (
            json!({"backendRef":"bridge"}),
            "must name an HTTP API backend",
        ),
        (
            json!({"backendRef":"default","expose":{"includes":["get_public_item"],"excludes":["get_public_item"]}}),
            "both contain get_public_item",
        ),
        (
            json!({"backendRef":"default","expose":{"includes":["GetPublicItem"]}}),
            "snake_case",
        ),
        (
            json!({"backendRef":"default","openapiPath":"missing.yaml"}),
            "missing.yaml",
        ),
        (
            json!({"backendRef":"default","openapiPath":"broken.json"}),
            "expected OpenAPI 2.0 or 3.x",
        ),
    ] {
        std::fs::write(work.path().join("broken.json"), r#"{"unrelated":true}"#).unwrap();
        let mut invalid = source.clone();
        invalid["spec"]["nativeTools"] = json!([group]);
        let error = Manifest::from_resource(invalid)
            .and_then(|mut manifest| resolve_manifest(&mut manifest, &root))
            .err()
            .expect(message);
        assert!(format!("{error:#}").contains(message), "{error:#}");
    }

    let mut empty = source;
    empty["spec"]["nativeTools"] = json!([]);
    let mut manifest = Manifest::from_resource(empty).unwrap();
    resolve_manifest(&mut manifest, &root).unwrap();
    assert!(manifest.spec.native_tools.is_empty());
}
