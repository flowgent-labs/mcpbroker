use mcpbroker_common::{
    config::{Config, TransportKind},
    model::{
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse},
        Manifest, NamespaceSeparator, API_VERSION, GROUP, KIND, PLURAL, VERSION,
    },
};
use serde_json::json;

#[test]
fn catalog_virtual_tools_describe_their_operations() {
    let catalog = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver");
    for entry in std::fs::read_dir(catalog).unwrap() {
        let path = entry.unwrap().path();
        if !path
            .to_string_lossy()
            .ends_with(".v1.virtualmcpserver.yaml")
        {
            continue;
        }
        let mut document: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        document.apply_merge().unwrap();
        if let Some(tools) = document["spec"]["virtualTools"].as_sequence() {
            for tool in tools {
                assert!(
                    tool["description"]
                        .as_str()
                        .is_some_and(|description| !description.trim().is_empty()),
                    "{}: virtual tool {:?} needs a description",
                    path.display(),
                    tool["name"]
                );
            }
        }
    }
}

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
    assert_eq!(
        document["broker"]["secret_dir"].as_str(),
        Some("/run/secrets/mcpbroker/broker")
    );
    assert_eq!(document["broker"]["deploy"]["mode"].as_str(), Some("host"));
    assert_eq!(
        document["broker"]["protocol"]["namespace_separator"].as_str(),
        Some("__")
    );
    assert_eq!(
        document["server"]["broker"]["write_timeout"].as_str(),
        Some("60s")
    );
    let sections: Vec<_> = config_source
        .lines()
        .filter(|line| line.ends_with(':') && !line.starts_with(' '))
        .map(|line| line.trim_end_matches(':'))
        .collect();
    assert_eq!(
        sections,
        [
            "server",
            "mgmt",
            "logging",
            "cache",
            "storage",
            "controller",
            "broker",
            "relayer"
        ]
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
    let catalog = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver",
    );
    let shared_catalog = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver");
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
        assert!(std::fs::symlink_metadata(resource).unwrap().is_symlink());
        assert_eq!(
            resource.canonicalize().unwrap(),
            shared_catalog
                .join(resource.file_name().unwrap())
                .canonicalize()
                .unwrap()
        );
        let mut document: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(resource).unwrap()).unwrap();
        document.apply_merge().unwrap();
        let name = document["metadata"]["name"].as_str().unwrap();
        assert_eq!(
            resource.file_name().unwrap(),
            format!("{name}.v1.virtualmcpserver.yaml").as_str()
        );
        for backend in document["spec"]["backends"]["services"]
            .as_sequence()
            .unwrap()
        {
            if backend["kind"].as_str() == Some("relay") {
                assert_eq!(
                    backend["tunnel"]["type"].as_str(),
                    Some("FILE"),
                    "{}",
                    resource.display()
                );
            }
        }
    }
    manifests.extend(resources);
    for (name, enabled) in [
        (
            "postgres-query-connect-relay",
            cfg!(feature = "db-postgres"),
        ),
        ("mongo-query-connect-relay", cfg!(feature = "db-mongodb")),
        (
            "clickhouse-native-query-file-relay",
            cfg!(feature = "db-clickhouse"),
        ),
    ] {
        if enabled {
            manifests.push(shared_catalog.join(format!("{name}.v1.virtualmcpserver.yaml")));
        }
    }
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
        Manifest::read(&path).unwrap_or_else(|err| panic!("{}: {err:#}", path.display()));
    }
}

#[test]
fn http_steps_select_a_named_backend() {
    let source = include_str!(
        "../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonatype-iq.v1.virtualmcpserver.yaml"
    );
    let manifest = Manifest::parse(source).unwrap();
    let document = serde_json::to_value(manifest).unwrap();
    assert_eq!(
        document["spec"]["virtualTools"][0]["pipeline"][1]["spec"]["backendRef"],
        "sonatype-iq"
    );
    for (reference, error) in [
        (
            "backendRef: missing",
            "spec.backend_ref must reference kind: api",
        ),
        ("upstream: sonatype-iq", "unknown field `upstream`"),
    ] {
        let source = source.replacen("backendRef: sonatype-iq", reference, 1);
        let err = Manifest::parse(&source)
            .err()
            .expect("reject invalid backend reference");
        assert!(format!("{err:#}").contains(error), "{err:#}");
    }
}

#[test]
fn named_backend_tls_and_auth_round_trip() {
    let source = r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: inline-backends}
spec:
  backends:
    tlss:
      - name: first
        mode: TLS
        verify: true
    auths:
      - name: first
        static:
          tokenRef: READER_TOKEN
    services:
      - name: first
        kind: api
        api: {endpoint: 'https://first.example.org'}
        tlsRef: first
        authRef: first
      - name: second
        kind: api
        api: {endpoint: 'https://second.example.org'}
        tlsRef: first
        authRef: first
"#;
    let manifest = Manifest::parse(source).unwrap();
    let document = serde_json::to_value(&manifest).unwrap();
    assert_eq!(
        document["spec"]["backends"]["auths"][0]["static"]["tokenRef"],
        "READER_TOKEN"
    );
    assert_eq!(document["spec"]["backends"]["tlss"][0]["mode"], "TLS");
    assert_eq!(
        document["spec"]["backends"]["tlss"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        document["spec"]["backends"]["services"][1]["authRef"],
        "first"
    );
    assert!(Manifest::from_resource(document.clone()).is_ok());
    let mut duplicate = document.clone();
    let profiles = duplicate["spec"]["backends"]["tlss"]
        .as_array_mut()
        .unwrap();
    profiles.push(profiles[0].clone());
    assert!(
        format!("{:#}", Manifest::from_resource(duplicate).err().unwrap())
            .contains("duplicate TLS profile")
    );
    let mut legacy = document;
    legacy["spec"]["backends"] = legacy["spec"]["backends"]["services"].take();
    assert!(Manifest::from_resource(legacy).is_err());
    for (from, to) in [
        ("tokenRef: READER_TOKEN", "tokenEnv: READER_TOKEN"),
        (
            "tokenRef: READER_TOKEN",
            "tokenRef: READER_TOKEN\n          token: Bearer secret",
        ),
        ("verify: true", "cert_verify: true"),
        ("authRef: first", "authRef: missing"),
        ("tlsRef: first", "tlsRef: missing"),
    ] {
        assert!(
            Manifest::parse(&source.replace(from, to)).is_err(),
            "{from} -> {to}"
        );
    }
}

#[test]
fn backend_transport_selects_an_explicit_route() {
    let source = include_str!(
        "../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml"
    );
    let mut manifest = Manifest::parse(source).unwrap();
    let spec = &manifest.spec;
    let environments = ["platdev", "platsit", "platuat"];
    for environment in environments {
        let backend = format!("clickhouse-mcp_{environment}");
        assert!(!spec.effective_upstreams().unwrap().contains_key(&backend));
        assert!(spec.backend(&backend).unwrap().endpoint.is_empty());
        let (name, relay) = spec
            .tunnel_relay(spec.backend(&backend).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(name, "relay-bridge");
        let tunnel = relay.relay_tunnel().unwrap();
        assert_eq!(tunnel.endpoint(), "file:///workspace/.cache");
        assert_eq!(tunnel.kind, TransportKind::File);
    }
    let default =
        Manifest::parse(&source.replace("          endpoint: file:///workspace/.cache\n", ""))
            .unwrap();
    let tunnel = default
        .spec
        .backend("relay-bridge")
        .unwrap()
        .relay_tunnel()
        .unwrap();
    assert_eq!(tunnel.endpoint(), "file:///var/run/mcpbroker/relay/file_q");
    let mixed = source
        .replace("type: FILE", "type: fIlE")
        .replace("mode: PSK", "mode: pSk");
    Manifest::parse(&mixed).unwrap();
    let schema = serde_json::from_str(include_str!(
        "../../../etc/manifests/schema/virtualmcpserver.v1.schema.json"
    ))
    .unwrap();
    let mut mixed: serde_yaml::Value = serde_yaml::from_str(&mixed).unwrap();
    mixed.apply_merge().unwrap();
    jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&serde_json::to_value(mixed).unwrap())
        .unwrap();

    for (from, to) in [
        ("type: FILE", "type: unknown"),
        ("mode: PSK", "mode: TLS"),
        (
            "        pskSecretRef: RELAY_PSK  # Key in the VMS dotenv file.\n",
            "",
        ),
        ("file:///workspace/.cache", "ftp://relay.example.com/"),
        (
            "tunnelRef: relay-bridge",
            "tunnelRef: clickhouse-mcp_platdev",
        ),
        ("tunnelRef: relay-bridge", "tunnelRef: absent"),
    ] {
        assert!(source.contains(from), "missing fixture field: {from}");
        assert!(
            Manifest::parse(&source.replace(from, to)).is_err(),
            "{from} -> {to}"
        );
    }
    assert!(Manifest::parse(&source.replace("relay-bridge", "relay-proxy")).is_err());
    assert!(Manifest::parse(&source.replace(
        "backendRef: *clickhouse_platdev",
        "backendRef: relay-bridge"
    ))
    .is_err());

    let mut direct = manifest.clone();
    let api = direct
        .spec
        .backends
        .iter_mut()
        .find(|backend| backend.name == "clickhouse-mcp_platdev")
        .unwrap();
    api.tunnel = Some(mcpbroker_common::model::BackendTunnel::Reference(
        "local".into(),
    ));
    assert!(direct.validate().is_err());
    assert!(jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&serde_json::to_value(&direct).unwrap())
        .is_err());

    let mut file_with_endpoint = manifest.clone();
    file_with_endpoint
        .spec
        .backends
        .iter_mut()
        .find(|backend| backend.name == "clickhouse-mcp_platdev")
        .unwrap()
        .endpoint = "https://ignored.example.org/mcp".into();
    file_with_endpoint.validate().unwrap();

    manifest
        .spec
        .backends
        .iter_mut()
        .find(|backend| backend.name == "relay-bridge")
        .unwrap()
        .tunnel = Some(serde_yaml::from_str(
        "{type: CONNECT, endpoint: https://relay.example.com, tls: {mode: TLS, ca_cert: /certs/ca.pem}}",
    ).unwrap());
    assert!(manifest.validate().is_err());
    for environment in environments {
        manifest
            .spec
            .backends
            .iter_mut()
            .find(|backend| backend.name == format!("clickhouse-mcp_{environment}"))
            .unwrap()
            .endpoint = format!("https://clickhouse-mcp.{environment}.internal/mcp");
    }
    manifest.validate().unwrap();
    let upstreams = manifest.spec.effective_upstreams().unwrap();
    for environment in environments {
        assert_eq!(
            upstreams[&format!("clickhouse-mcp_{environment}")].endpoint,
            format!("https://clickhouse-mcp.{environment}.internal/mcp")
        );
    }
}

#[test]
fn relay_tunnel_modes_require_their_own_credentials() {
    use mcpbroker_common::model::RelayTunnel;

    for (source, valid) in [
        ("{type: FILE, tls: {mode: NONE}}", true),
        ("{type: FILE, tls: {mode: PSK, psk_secret_ref: RELAY_PSK}}", true),
        ("{type: FILE, tls: {mode: PSK}}", false),
        ("{type: FILE, tls: {mode: TLS, ca_cert: /certs/ca.pem}}", false),
        ("{type: FILE, tls: {mode: MTLS, ca_cert: /certs/ca.pem, client_cert: /certs/client.pem, client_key_env: CLIENT_TLS_KEY}}", false),
        ("{type: CONNECT, endpoint: http://127.0.0.1:8081, tls: {mode: NONE}}", true),
        ("{type: CONNECT, endpoint: https://relay.example.com, tls: {mode: PSK, psk_secret_ref: RELAY_PSK}}", false),
        ("{type: CONNECT, endpoint: https://relay.example.com, tls: {mode: TLS}}", false),
        ("{type: CONNECT, endpoint: https://relay.example.com, tls: {mode: TLS, ca_cert: /certs/ca.pem}}", true),
        ("{type: CONNECT, endpoint: https://relay.example.com, tls: {mode: MTLS, ca_cert: /certs/ca.pem, client_cert: /certs/client.pem}}", false),
        ("{type: CONNECT, endpoint: https://relay.example.com, tls: {mode: MTLS, ca_cert: /certs/ca.pem, client_cert: /certs/client.pem, client_key_env: CLIENT_TLS_KEY}}", true),
    ] {
        assert_eq!(serde_yaml::from_str::<RelayTunnel>(source).unwrap().validate().is_ok(), valid, "{source}");
    }
}

#[test]
fn command_permissions_and_tls_follow_the_backend_kind() {
    let source = r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: backend-contract}
spec:
  backends:
    tlss:
      - name: relay-bridge
        mode: PSK
        pskSecretRef: RELAY_PSK
      - name: direct-upstream
        verify: true
        mode: TLS
        serverName: service.example.com
    auths:
      - name: reader
        static: {tokenRef: READER_TOKEN}
    services:
      - name: relay-bridge
        kind: relay
        tunnel: {type: FILE}
        tlsRef: relay-bridge
      - name: direct-upstream
        kind: api
        api:
          endpoint: https://service.example.com/mcp
        tunnelRef: local
        tlsRef: direct-upstream
      - name: remote-command
        kind: command
        tunnelRef: relay-bridge
        timeout: 30s
        fileMaxBytes: 4096
        permissions:
          prefixEnvs: [KUBE_, KUBECONFIG]
          allow: ['Bash(gcloud *)', 'WebFetch(domain:github.com)']
          deny: ['Read(./.env)']
      - name: local-command
        kind: command
        tunnelRef: local
        permissions: {allow: ['Bash(echo *)']}
"#;
    let manifest = Manifest::parse(source).unwrap();
    assert!(matches!(
        &manifest.spec.backend("local-command").unwrap().tunnel,
        Some(mcpbroker_common::model::BackendTunnel::Reference(name)) if name == "local"
    ));
    assert!(
        manifest
            .spec
            .backend("direct-upstream")
            .unwrap()
            .tls
            .as_ref()
            .unwrap()
            .verify
    );
    assert!(manifest
        .spec
        .effective_upstreams()
        .unwrap()
        .contains_key("direct-upstream"));

    for (from, to, message) in [
        (
            "        tunnelRef: relay-bridge\n",
            "",
            "command backend requires tunnel",
        ),
        (
            "        tunnelRef: local\n        permissions",
            "        tunnelRef: local\n        authRef: reader\n        permissions",
            "local command cannot configure",
        ),
        (
            "        tunnelRef: local\n        permissions",
            "        tunnelRef: local\n        tlsRef: direct-upstream\n        permissions",
            "local command cannot configure",
        ),
        (
            "        kind: relay\n",
            "        kind: relay\n        tunnelRef: local\n",
            "cannot configure tunnelRef",
        ),
        (
            "serverName: service.example.com",
            "serverName: wrong.example.com",
            "TLS server_name",
        ),
        (
            "verify: true",
            "verify: false",
            "certificate verification is required",
        ),
        (
            "verify: true",
            "verify: true\n        clientCert: invalid",
            "requires both client_cert and client_key",
        ),
        (
            "verify: true",
            "verify: true\n        caCert: invalid",
            "ca_cert",
        ),
        ("Bash(echo *)", "Bash(echo", "command permission"),
    ] {
        let error = Manifest::parse(&source.replace(from, to))
            .err()
            .expect(message);
        assert!(format!("{error:#}").contains(message), "{error:#}");
    }
}

#[tokio::test]
async fn bundled_examples_import_into_the_local_catalog() {
    use mcpbroker_common::storage::{import_manifests, VirtualServerStore};

    let work = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.storage.sqlite.url = format!("sqlite://{}", work.path().join("broker.db").display());
    let store = VirtualServerStore::connect(&config.storage, &config.secrets)
        .await
        .unwrap();
    let examples =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../etc/manifests/mcpserver");
    import_manifests(
        &store,
        &examples,
        config.broker.protocol.namespace_separator,
    )
    .await
    .unwrap();
    let entry = store.get("httpbin-mcp").await.unwrap().unwrap();
    assert_eq!(entry.status, "imported");
    assert!(entry.endpoint.is_none());
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver",
    );
    import_manifests(&store, &cases, config.broker.protocol.namespace_separator)
        .await
        .unwrap();
    let entry = store
        .get("clickhouse-api-query-file-relay")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(entry.status, "imported");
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
        config.storage.postgres.secret_ref = "MCP_BROKER_TEST_POSTGRES_PASSWORD".into();
    }
    let store = VirtualServerStore::connect(&config.storage, &config.secrets)
        .await
        .unwrap();
    let mut manifest = Manifest::read(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../etc/manifests/mcpserver/httpbin.v1.virtualmcpserver.yaml"),
    )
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
    let source = include_str!("../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-log-query.v1.virtualmcpserver.yaml");
    let manifest = Manifest::parse(source).unwrap();
    let canonical = serde_json::to_value(manifest).unwrap();
    let command = &canonical["spec"]["virtualTools"][0]["pipeline"][1]["spec"];
    assert_eq!(command["backendRef"], "command-exec");
    assert_eq!(command["invoke"]["command"], "gcloud");
    assert_eq!(command["outputMode"], "file");

    for legacy in ["backend", "target", "backend_ref"] {
        let source = source.replace(
            "backendRef: command-exec",
            &format!("{legacy}: command-exec"),
        );
        let error = Manifest::parse(&source).err().expect("reject legacy field");
        assert!(format!("{error:#}").contains(&format!("unknown field `{legacy}`")));
    }
}

#[test]
fn relayed_tool_calls_use_the_mcp_method_and_double_underscore_route() {
    let hops = ["west".into(), "edge".into()];
    let name = mcpbroker_common::model::relay_tool_name(
        NamespaceSeparator::Double,
        &hops,
        "command-exec",
        "gcp_log_download",
    );
    assert_eq!(
        mcpbroker_common::model::relay_tool_name(
            NamespaceSeparator::Single,
            &hops,
            "command-exec",
            "gcp_log_download"
        ),
        "west_edge_command-exec_gcp_log_download"
    );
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
broker:
  protocol:
    namespace_separator: "__"
relayer:
  backends:
    services:
      - name: command-exec
        kind: command
        permissions:
          allow: ["Bash(kubectl version --client)"]
          deny: []
      - name: sample
        kind: api
        endpoint: https://example.org/mcp
        secret_ref: UPSTREAM_FIXTURE_TOKEN
      - name: west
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
    let mut relay = config.relayer;
    let tunnel = serde_yaml::from_str(
        "{type: FILE, endpoint: 'file:///workspace/mailbox', tls: {mode: NONE}}",
    )
    .unwrap();
    relay
        .configure_tunnel(&tunnel, Some("/srv/team/mailbox".into()))
        .unwrap();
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
    assert_eq!(queue.poll_interval.as_millis(), 20);
    assert_eq!(relay.bridge.poll_interval.unwrap().as_millis(), 20);
    assert_eq!(relay.bridge.listen.port(), 8090);
    use mcpbroker_common::config::RelayBackend;
    assert!(matches!(&relay.backends.services["command-exec"],
        RelayBackend::Command(command) if command.permissions.as_ref().unwrap().deny == Some(Vec::new())));
    assert!(matches!(&relay.backends.services["sample"],
        RelayBackend::Api(upstream) if upstream.secret_ref == "UPSTREAM_FIXTURE_TOKEN"));
    assert!(matches!(&relay.backends.services["west"],
        RelayBackend::Relay(peer) if peer.timeout.unwrap().as_secs() == 45));
    assert_eq!(config.logging.level, "INFO");
}
