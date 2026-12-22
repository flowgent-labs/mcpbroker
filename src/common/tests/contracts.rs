use mcp_broker_common::{
    config::Config,
    model::{
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse},
        Manifest, API_VERSION, GROUP, KIND, PLURAL, VERSION,
    },
};
use serde_json::json;

#[test]
fn example_and_configuration_match_the_public_contract() {
    let config_source = include_str!("../../../etc/mcpbroker.yaml");
    let _: Config = serde_yaml::from_str(config_source).expect("parse main configuration");
    let sections: Vec<_> = config_source
        .lines()
        .filter(|line| line.ends_with(':') && !line.starts_with(' '))
        .map(|line| line.trim_end_matches(':'))
        .collect();
    assert_eq!(
        sections,
        ["server", "mgmt", "logging", "cache", "storage", "secret", "relay", "broker"]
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
    for yaml in [
        include_str!("../../../etc/manifests/mcpserver/httpbin-mcp.yaml"),
        include_str!("../../../use-cases/sonarqube-mcp/deploy/sonarqube-mcp/manifest.yaml"),
        include_str!("../../../use-cases/gcp-logging-mcp/deploy/gcp-logging-mcp/manifest.yaml"),
        include_str!(
            "../../../use-cases/k8s-flink-diagnosis-mcp/deploy/k8s-flink-diagnosis-mcp/manifest.yaml"
        ),
    ] {
        let manifest = Manifest::parse(yaml).expect("load example manifest");
        let json = serde_json::to_value(manifest).unwrap();
        validator
            .validate(&json)
            .expect("validate example manifest against schema");
    }
}

#[test]
fn relay_ids_distinguish_notifications_and_preserve_decimal_identity() {
    let absent = JsonRpcRequest::parse(br#"{"jsonrpc":"2.0","method":"ping"}"#).unwrap();
    assert_eq!(absent.id, None);
    let explicit =
        JsonRpcRequest::parse(br#"{"jsonrpc":"2.0","method":"ping","id":null}"#).unwrap();
    assert_eq!(explicit.id, Some(json!(null)));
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
fn standalone_relay_configuration_is_shared_by_both_roles() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        file.path(),
        r#"
queue:
  mbox_vm_path: /workspace/mailbox
  mbox_host_path: /srv/team/mailbox
  poll_interval: 40ms
proxy:
  listen: 127.0.0.1:8090
  poll_interval: 20ms
server:
  command:
    permissions:
      allow: ["Bash(kubectl version --client)"]
      deny: []
  upstream:
    sample:
      url: https://example.org/mcp
      auth_value: fixture
logging:
  level: INFO
"#,
    )
    .unwrap();
    let config = Config::load_relay(file.path()).expect("load source relay configuration");
    let relay = config.relay;
    assert_eq!(relay.transport.kind, "file_queue");
    let queue = relay.transport.file_queue;
    assert_eq!(
        queue.mbox_vm_path.as_deref(),
        Some(std::path::Path::new("/workspace/mailbox"))
    );
    assert_eq!(
        queue.mbox_host_path.as_deref(),
        Some(std::path::Path::new("/srv/team/mailbox"))
    );
    assert_eq!(queue.poll_interval.as_millis(), 40);
    assert_eq!(relay.proxy.poll_interval.unwrap().as_millis(), 20);
    assert_eq!(relay.proxy.listen.port(), 8090);
    assert_eq!(
        relay.server.command.permissions.unwrap().deny,
        Some(Vec::new())
    );
    assert_eq!(
        relay.server.upstream.targets["sample"]
            .auth_value
            .as_deref(),
        Some("fixture")
    );
    assert_eq!(config.logging.level, "INFO");
}
