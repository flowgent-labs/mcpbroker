use mcpbroker_common::{
    config::{Config, TransportKind},
    model::{
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse},
        Manifest, API_VERSION, GROUP, KIND, PLURAL, VERSION,
    },
};
use serde_json::json;

#[test]
fn example_and_configuration_match_the_public_contract() {
    let config_source = include_str!("../../../etc/mcpbroker.yaml");
    let mut config_file = tempfile::NamedTempFile::new().unwrap();
    use std::io::Write;
    config_file.write_all(config_source.as_bytes()).unwrap();
    Config::load(config_file.path()).expect("load main configuration");
    let document: serde_yaml::Value = serde_yaml::from_str(config_source).unwrap();
    let sqlite_url = "sqlite:///opt/mcpbroker/.sqlite/mcpbroker.db";
    assert_eq!(Config::default().storage.sqlite.url, sqlite_url);
    assert_eq!(
        document["storage"]["sqlite"]["url"].as_str(),
        Some(sqlite_url)
    );
    assert_eq!(document["server"].as_mapping().unwrap().len(), 3);
    assert_eq!(document["broker"].as_mapping().unwrap().len(), 1);
    let sections: Vec<_> = config_source
        .lines()
        .filter(|line| line.ends_with(':') && !line.starts_with(' '))
        .map(|line| line.trim_end_matches(':'))
        .collect();
    assert_eq!(
        sections,
        ["server", "mgmt", "logging", "cache", "storage", "secret", "broker", "relayer"]
    );
    let schema: serde_json::Value = serde_json::from_str(include_str!(
        "../../../etc/manifests/schema/virtualmcpserver.v1.schema.json"
    ))
    .unwrap();
    let crd: serde_json::Value = serde_yaml::from_str(include_str!(
        "../../../deploy/helm/mcpbroker/crds/virtualmcpservers.mcpbroker.io.yaml"
    ))
    .unwrap();
    assert_eq!(API_VERSION, format!("{GROUP}/{VERSION}"));
    assert_eq!(schema["properties"]["apiVersion"]["const"], API_VERSION);
    assert_eq!(crd["spec"]["group"], GROUP);
    assert_eq!(crd["spec"]["names"]["kind"], KIND);
    assert_eq!(crd["spec"]["names"]["plural"], PLURAL);
    assert!(crd["spec"]["versions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|version| {
            version["name"] == VERSION && version["served"] == true && version["storage"] == true
        }));
    let validator = jsonschema::validator_for(&schema).expect("compile manifest schema");
    let examples =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../etc/manifests/mcpserver");
    let catalog = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver");
    let mut manifests: Vec<_> = std::fs::read_dir(examples)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let resources: Vec<_> = std::fs::read_dir(catalog)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.to_string_lossy()
                .ends_with(".v1.virtualmcpserver.yaml")
        })
        .collect();
    assert!(!resources.is_empty());
    for resource in &resources {
        let document: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(resource).unwrap()).unwrap();
        let name = document["metadata"]["name"].as_str().unwrap();
        assert_eq!(
            resource.file_name().unwrap(),
            format!("{name}.v1.virtualmcpserver.yaml").as_str()
        );
        for (name, backend) in document["spec"]["backends"].as_mapping().unwrap() {
            assert!(
                backend["auth"]["oidc"]["enabled"].as_bool().is_some(),
                "{}: backend {name:?} must declare auth.oidc.enabled",
                resource.display()
            );
        }
    }
    manifests.extend(resources);
    for path in manifests {
        if path.extension().and_then(|ext| ext.to_str()) != Some("yaml") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let manifest =
            Manifest::parse(&source).unwrap_or_else(|err| panic!("{}: {err:#}", path.display()));
        let json = serde_json::to_value(manifest).unwrap();
        validator
            .validate(&json)
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    }
}

#[tokio::test]
async fn bundled_examples_import_into_the_local_catalog() {
    use mcpbroker_common::storage::{import_manifests, VirtualServerStore};

    let work = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.storage.sqlite.url = format!("sqlite://{}", work.path().join("broker.db").display());
    let store = VirtualServerStore::connect(&config.storage, &config.secret)
        .await
        .unwrap();
    let examples =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../etc/manifests/mcpserver");
    import_manifests(&store, &examples).await.unwrap();
    let entry = store.get("httpbin-mcp").await.unwrap().unwrap();
    assert_eq!(entry.status, "imported");
    assert!(entry.endpoint.is_none());
}

#[tokio::test]
async fn registry_preserves_identity_and_rejects_stale_desired_updates() {
    use mcpbroker_common::{config::StorageProvider, storage::VirtualServerStore};

    let work = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.storage.sqlite.url = format!("sqlite://{}", work.path().join("registry.db").display());
    if let Ok(url) = std::env::var("MCP_BROKER_TEST_POSTGRES_URL") {
        config.storage.provider = StorageProvider::Postgres;
        config.storage.postgres.url = url;
        config.storage.postgres.username = "broker_test".into();
        config.storage.postgres.password = "${MCP_BROKER_TEST_POSTGRES_PASSWORD}".into();
    }
    let store = VirtualServerStore::connect(&config.storage, &config.secret)
        .await
        .unwrap();
    let mut manifest = Manifest::parse(include_str!(
        "../../../etc/manifests/mcpserver/httpbin.v1.virtualmcpserver.yaml"
    ))
    .unwrap();
    manifest.metadata.name = format!("registry-{}", uuid::Uuid::now_v7());
    manifest
        .metadata
        .labels
        .insert("tier".into(), "payments".into());
    let name = manifest.metadata.name.clone();
    assert!(store
        .set_resource(&manifest, "first", 1, None)
        .await
        .unwrap());
    assert!(store.get(&name).await.unwrap().is_none());
    assert!(!store.reserve(&manifest, None).await.unwrap());
    assert!(store.reserve(&manifest, Some(("first", 1))).await.unwrap());
    assert!(store
        .transition(&name, "provisioning", "ready", Some("http://localhost/mcp"))
        .await
        .unwrap());
    let applied = store.get(&name).await.unwrap().unwrap();
    assert_eq!(
        uuid::Uuid::parse_str(&applied.id)
            .unwrap()
            .get_version_num(),
        7
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&applied.tags).unwrap(),
        json!({"tier":"payments"})
    );

    manifest
        .metadata
        .labels
        .insert("tier".into(), "risk".into());
    assert!(store
        .set_resource(&manifest, "first", 2, None)
        .await
        .unwrap());
    assert!(!store
        .set_resource(&manifest, "first", 1, None)
        .await
        .unwrap());
    assert_eq!(
        store
            .get(&name)
            .await
            .unwrap()
            .unwrap()
            .manifest()
            .unwrap()
            .metadata
            .labels["tier"],
        "payments"
    );
    assert!(store
        .transition(&name, "ready", "deleting", None)
        .await
        .unwrap());
    store.remove(&name).await.unwrap();
    assert!(!store.reserve(&manifest, Some(("first", 1))).await.unwrap());
    assert!(store.reserve(&manifest, Some(("first", 2))).await.unwrap());
    assert_eq!(store.get(&name).await.unwrap().unwrap().id, applied.id);

    store.mark_resource_deleted(&name, "first").await.unwrap();
    assert!(store
        .transition(&name, "provisioning", "deleting", None)
        .await
        .unwrap());
    store.remove(&name).await.unwrap();
    assert!(store.desired(&name).await.unwrap().unwrap().is_deleted());
    assert!(!store
        .set_resource(&manifest, "first", 3, None)
        .await
        .unwrap());
    assert!(store
        .set_resource(&manifest, "next", 1, Some("first"))
        .await
        .unwrap());
    assert!(store.reserve(&manifest, Some(("next", 1))).await.unwrap());
    assert_eq!(store.get(&name).await.unwrap().unwrap().id, applied.id);
}

#[test]
fn command_backend_serializes_with_its_canonical_name() {
    let source = include_str!("../../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-log-query.v1.virtualmcpserver.yaml");
    let manifest = Manifest::parse(source).unwrap();
    let legacy = Manifest::parse(&source.replace(
        "backend: command-exec",
        "target: command-exec\n        mode: jsonrpc2",
    ))
    .expect("read a previously saved manifest");
    let canonical = serde_json::to_value(manifest).unwrap();
    assert_eq!(serde_json::to_value(legacy).unwrap(), canonical);
    let command = &canonical["spec"]["virtualTools"][0]["pipeline"][1]["spec"];
    assert_eq!(command["backend"], "command-exec");
    assert!(command.get("target").is_none());
    assert!(command.get("mode").is_none());

    let mut archived = canonical.clone();
    archived["spec"]["commandRelayEndpoint"] = serde_json::Value::Null;
    let reloaded =
        Manifest::from_resource(archived).expect("load a stored record without a relay endpoint");
    assert_eq!(serde_json::to_value(reloaded).unwrap(), canonical);

    let ambiguous = source.replace(
        "backend: command-exec",
        "backend: command-exec\n        target: command-exec",
    );
    let error = Manifest::parse(&ambiguous)
        .err()
        .expect("reject both names");
    assert!(format!("{error:#}").contains("duplicate field `backend`"));
}

#[test]
fn relayed_tool_calls_use_the_mcp_method_and_double_underscore_route() {
    let hops = ["west".into(), "edge".into()];
    let name = mcpbroker_common::model::relay_tool_name(&hops, "command-exec", "gcp_log_download");
    let arguments = json!({"command":"gcloud", "args":["version"]});
    let request = JsonRpcRequest::tool_call(json!(42), name, arguments.clone());
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        json!({
            "jsonrpc":"2.0",
            "id":42,
            "method":"tools/call",
            "params":{"name":"west__edge__command-exec__gcp_log_download","arguments":arguments}
        })
    );
}

#[test]
fn relay_ids_distinguish_notifications_and_preserve_decimal_identity() {
    let absent = JsonRpcRequest::parse(br#"{"jsonrpc":"2.0","method":"ping"}"#).unwrap();
    assert_eq!(absent.id, None);
    let explicit =
        JsonRpcRequest::parse(br#"{"jsonrpc":"2.0","method":"ping","id":null}"#).unwrap();
    assert_eq!(explicit.id, Some(json!(null)));
    let envelope = json!({
        "jsonrpc": "2.0", "id": 5, "method": "tools/call",
        "params": {"name": "upstream__inspect", "_meta": {"progressToken": 2}},
        "trace": {"fixture": true}
    });
    let request = JsonRpcRequest::parse(&serde_json::to_vec(&envelope).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), envelope);
    let numeric = |text: &str| id_key(&serde_json::from_str(text).unwrap());
    assert_eq!(
        numeric("1234567890123456789012345678900"),
        numeric("12345678901234567890123456789e2")
    );
    assert_ne!(numeric("9007199254740992"), numeric("9007199254740993"));
    let empty = JsonRpcResponse::new(json!(1), Ok(json!(null)));
    let reply: JsonRpcResponse =
        serde_json::from_value(serde_json::to_value(empty).unwrap()).unwrap();
    assert_eq!(reply.into_result().unwrap(), json!(null));
}

#[test]
fn relay_configuration_is_shared_by_both_roles() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        file.path(),
        r#"
relayer:
  transport:
    type: file
    file:
      mbox_vm_path: /workspace/mailbox
      mbox_host_path: /srv/team/mailbox
      poll_interval: 40ms
  namespace_separator: "__"
  backends:
    command-exec:
      kind: command
      permissions:
        allow: ["Bash(kubectl version --client)"]
        deny: []
    sample:
      kind: upstream
      url: https://example.org/mcp
      auth_env: UPSTREAM_FIXTURE_TOKEN
    west:
      kind: relay
      endpoint: https://relay.example.org/mcp
      timeout: 45s
  bridge:
    listen: 127.0.0.1:8090
    poll_interval: 20ms
logging:
  level: INFO
"#,
    )
    .unwrap();
    let config = Config::load_relay(file.path()).expect("load shared relay configuration");
    let relay = config.relayer;
    assert_eq!(relay.transport.kind, TransportKind::File);
    let queue = relay.transport.file;
    assert_eq!(
        queue.mbox_vm_path.as_deref(),
        Some(std::path::Path::new("/workspace/mailbox"))
    );
    assert_eq!(
        queue.mbox_host_path.as_deref(),
        Some(std::path::Path::new("/srv/team/mailbox"))
    );
    assert_eq!(queue.poll_interval.as_millis(), 40);
    assert_eq!(relay.bridge.poll_interval.unwrap().as_millis(), 20);
    assert_eq!(relay.bridge.listen.port(), 8090);
    use mcpbroker_common::config::RelayBackend;
    assert!(matches!(&relay.backends["command-exec"],
        RelayBackend::Command(command) if command.permissions.as_ref().unwrap().deny == Some(Vec::new())));
    assert!(matches!(&relay.backends["sample"],
        RelayBackend::Upstream(upstream) if upstream.auth_env.as_deref() == Some("UPSTREAM_FIXTURE_TOKEN")));
    assert!(matches!(&relay.backends["west"],
        RelayBackend::Relay(peer) if peer.timeout.unwrap().as_secs() == 45));
    assert_eq!(config.logging.level, "INFO");
}
