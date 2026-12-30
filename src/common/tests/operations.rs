use mcpbroker_common::{
    config::{Config, StorageProvider, TransportKind},
    model::Manifest,
    openapi::{resolve_manifest, SchemaRoot},
    storage::{DeploymentUpdate, RelayHeartbeat, VirtualServerStore},
};

const MANIFEST: &str = r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: operations-fixture}
spec:
  backends:
    static_services:
      - name: service
        kind: api
        api:
          endpoint: https://fixture.example/
          openapi:
            openapi: 3.0.3
            info: {title: Fixture, version: '1'}
            paths:
              /customers:
                get:
                  operationId: listCustomers
                  responses:
                    '200': {description: ok}
  nativeTools:
    - backendRef: service
  virtualTools:
    - name: output
      pipeline:
        - id: done
          kind: return
          spec: {expr: '42'}
"#;

async fn store(work: &tempfile::TempDir) -> VirtualServerStore {
    let mut config = Config::default();
    config.storage.sqlite.url = format!("sqlite://{}", work.path().join("broker.db").display());
    if let Ok(url) = std::env::var("MCP_BROKER_TEST_POSTGRES_URL") {
        config.storage.provider = StorageProvider::Postgres;
        config.storage.postgres.url = url;
        config.storage.postgres.username = "broker_test".into();
        config.storage.postgres.secret_ref = "MCP_BROKER_TEST_POSTGRES_PASSWORD".into();
    }
    VirtualServerStore::connect(&config.storage, &config.secrets)
        .await
        .unwrap()
}

#[tokio::test]
async fn applied_inventory_and_history_follow_console_generations() {
    let work = tempfile::tempdir().unwrap();
    let store = store(&work).await;
    let mut manifest = Manifest::parse(MANIFEST).unwrap();
    resolve_manifest(&mut manifest, &SchemaRoot::Catalog(work.path())).unwrap();
    manifest.metadata.name = format!("fixture-{}", uuid::Uuid::now_v7());
    manifest.spec.virtual_tools[0].namespace = Some("alpha".into());
    let mut namespaced_tool = manifest.spec.virtual_tools[0].clone();
    namespaced_tool.namespace = Some("beta".into());
    manifest.spec.virtual_tools.push(namespaced_tool);
    let name = manifest.metadata.name.clone();
    assert!(store.reserve(&manifest, None).await.unwrap());
    let tools = store
        .inventory("native-tools", &name, "", 10, 0)
        .await
        .unwrap();
    assert_eq!(tools[0]["operation_id"], "listCustomers");
    assert_eq!(tools[0]["backend_ref"], "service");
    assert_eq!(tools[0]["http_mapping"]["path"], "/customers");
    assert_eq!(
        store.inventory("backends", &name, "", 10, 0).await.unwrap()[0]["kind"],
        "api"
    );

    let mut revision = manifest.clone();
    revision.spec.virtual_tools.clear();
    assert_eq!(
        store.stage_console(&name, 0, &revision).await.unwrap(),
        Some(1)
    );
    assert!(store
        .stage_console(&name, 0, &revision)
        .await
        .unwrap()
        .is_none());
    let tools = store
        .inventory("virtual-tools", &name, "", 10, 0)
        .await
        .unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["namespace"], "alpha");
    assert_eq!(tools[1]["namespace"], "beta");
    assert!(store.claim_console(&name, 1).await.unwrap());
    store
        .finish_console(&revision, 1, "http://127.0.0.1/mcp")
        .await
        .unwrap();
    assert!(store
        .inventory("virtual-tools", &name, "", 10, 0)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store.get(&name).await.unwrap().unwrap().applied_generation,
        1
    );

    for deployer in ["host", "docker", "k8s_envoy"] {
        store
            .record_deployment(DeploymentUpdate {
                server: &name,
                deployer,
                workload: "fixture",
                namespace: None,
                status: "running",
                event: Some("update"),
                endpoint: Some("http://127.0.0.1/mcp"),
                message: None,
            })
            .await
            .unwrap();
    }
    let workload = store.deployments(&name, "running", 10, 0).await.unwrap();
    assert_eq!(workload.len(), 3);
    let id = &workload[0].id;
    assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 7);
    assert_eq!(store.deployment(id).await.unwrap().unwrap().id, *id);
    assert!(store.deployment("invalid-id").await.unwrap().is_none());
    store.audit(None, "deploy", &name, "ok").await.unwrap();
    let events = store.audit_events(&name, 10, 0).await.unwrap();
    assert_eq!(
        uuid::Uuid::parse_str(events[0]["id"].as_str().unwrap())
            .unwrap()
            .get_version_num(),
        7
    );
    store
        .transition(&name, "ready", "deleting", None)
        .await
        .unwrap();
    store.remove(&name).await.unwrap();
    assert!(store.get(&name).await.unwrap().is_none());
    assert!(store
        .inventory("backends", &name, "", 10, 0)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store.deployment_events(&name, "", 10, 0).await.unwrap()[0].event_type,
        "update"
    );
}

#[tokio::test]
async fn heartbeat_expires_once_and_resolves_its_alert() {
    let work = tempfile::tempdir().unwrap();
    let store = store(&work).await;
    let node = format!("node-{}", uuid::Uuid::now_v7());
    let beat = || RelayHeartbeat {
        transport: node.clone(),
        kind: TransportKind::File,
        role: "bridge".into(),
        node_id: "bridge-1".into(),
        endpoint: None,
    };
    store.heartbeat(beat(), 30).await.unwrap();
    store.expire_relay_nodes(29).await.unwrap();
    assert_eq!(
        store.relay_nodes(&node, "", 10, 0).await.unwrap()[0].status,
        "online"
    );
    store.expire_relay_nodes(30).await.unwrap();
    store.expire_relay_nodes(31).await.unwrap();
    assert_eq!(
        store.relay_nodes(&node, "", 10, 0).await.unwrap()[0].status,
        "offline"
    );
    store.heartbeat(beat(), 60).await.unwrap();
    assert_eq!(
        store.relay_nodes(&node, "", 10, 0).await.unwrap()[0].status,
        "online"
    );
    assert!(store
        .alerts("resolved", 100, 0)
        .await
        .unwrap()
        .iter()
        .any(|alert| alert["rule_name"] == "relay_node_offline"));
}
