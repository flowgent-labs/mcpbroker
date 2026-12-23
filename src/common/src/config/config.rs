use std::path::Path;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use super::{
    BrokerConfig, CacheConfig, LoggingConfig, MgmtConfig, RelayConfig, SecretConfig, ServerConfig,
    StorageConfig,
};

const ENV_PREFIX: &str = "MCPBROKER__";

#[derive(PartialEq, Eq)]
enum Scope {
    Instance,
    ControlPlane,
    Relay,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub mgmt: MgmtConfig,
    pub logging: LoggingConfig,
    pub cache: CacheConfig,
    pub storage: StorageConfig,
    pub secret: SecretConfig,
    pub broker: BrokerConfig,
    pub relayer: RelayConfig,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        Self::read(path, Scope::Instance)
    }

    pub fn load_control_plane(path: &Path) -> Result<Self> {
        Self::read(path, Scope::ControlPlane)
    }

    pub fn load_relay(path: &Path) -> Result<Self> {
        Self::read(path, Scope::Relay)
    }

    fn read(path: &Path, scope: Scope) -> Result<Self> {
        let source =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        Self::parse(&source, scope, std::env::vars())
            .with_context(|| format!("parse {}", path.display()))
    }

    fn parse(
        source: &str,
        scope: Scope,
        environment: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self> {
        let defaults = serde_yaml::to_value(Self::default())?;
        let mut yaml: Value = serde_yaml::from_str(source)?;
        if scope == Scope::Relay {
            if let Some(bridge) = yaml
                .as_mapping_mut()
                .and_then(|mapping| mapping.remove("bridge"))
            {
                ensure!(
                    yaml.get("relayer")
                        .and_then(|config| config.get("bridge"))
                        .is_none(),
                    "configure only relayer.bridge or the standalone bridge section"
                );
                insert_override(&mut yaml, &["relayer".into(), "bridge".into()], bridge)?;
            }
        }
        let mut overrides: Vec<_> = environment
            .into_iter()
            .filter(|(key, _)| key.starts_with(ENV_PREFIX))
            .collect();
        overrides.sort_by(|(left, _), (right, _)| left.cmp(right));
        for (key, raw) in overrides {
            let name = key.trim_start_matches(ENV_PREFIX);
            let path: Vec<_> = name.split("__").map(str::to_ascii_lowercase).collect();
            if scope == Scope::ControlPlane
                && path.starts_with(&["broker".into(), "virtual_mcp_server".into()])
            {
                continue;
            }
            ensure!(
                !path.iter().any(String::is_empty),
                "invalid configuration override {key}"
            );
            let typed = path
                .iter()
                .try_fold(&yaml, |node, part| node.get(part.as_str()))
                .or_else(|| {
                    path.iter()
                        .try_fold(&defaults, |node, part| node.get(part.as_str()))
                });
            let value = if typed.is_some_and(Value::is_string) || raw.is_empty() {
                Value::String(raw)
            } else {
                serde_yaml::from_str(&raw).with_context(|| format!("invalid override {key}"))?
            };
            insert_override(&mut yaml, &path, value).with_context(|| format!("override {key}"))?;
        }
        let mut config: Self = serde_yaml::from_value(yaml)?;
        if scope == Scope::Instance {
            crate::model::validate_name(&config.broker.virtual_mcp_server.name)
                .context("broker.virtual_mcp_server.name")?;
        } else if scope == Scope::ControlPlane {
            config.broker.virtual_mcp_server = Default::default();
        }
        for (name, role) in [
            ("api", &config.server.api),
            ("broker", &config.server.broker),
        ] {
            ensure!(
                role.worker_threads > 0,
                "server.{name}.worker_threads must be positive"
            );
            ensure!(
                (1..=tokio::sync::Semaphore::MAX_PERMITS).contains(&role.max_in_flight_requests),
                "invalid server.{name}.max_in_flight_requests"
            );
        }
        config.relayer.validate()?;
        Ok(config)
    }
}

fn insert_override(root: &mut Value, path: &[String], value: Value) -> Result<()> {
    let (leaf, parents) = path.split_last().context("override path is empty")?;
    let mut node = root;
    for name in parents {
        if node.is_null() {
            *node = Value::Mapping(serde_yaml::Mapping::new());
        }
        node = node
            .as_mapping_mut()
            .context("expected a mapping")?
            .entry(Value::String(name.clone()))
            .or_insert(Value::Null);
    }
    if node.is_null() {
        *node = Value::Mapping(serde_yaml::Mapping::new());
    }
    node.as_mapping_mut()
        .context("expected a mapping")?
        .insert(Value::String(leaf.clone()), value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str, scope: Scope, overrides: &[(&str, &str)]) -> Result<Config> {
        Config::parse(
            source,
            scope,
            overrides
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string())),
        )
    }

    #[test]
    fn environment_overrides_use_the_role_and_relayer_namespaces() {
        let source = r#"
server:
  api: {bind: "127.0.0.1:8081", timeout: 45s}
  broker: {bind: "127.0.0.1:8082", timeout: 25s}
broker:
  virtual_mcp_server: {name: original}
"#;
        let config = parse(
            source,
            Scope::Instance,
            &[
                ("MCPBROKER__SERVER__API__BIND", "0.0.0.0:8090"),
                ("MCPBROKER__SERVER__API__WORKER_THREADS", "3"),
                (
                    "MCPBROKER__SERVER__BROKER__RESPONSE_MAX_MESSAGE_BYTES",
                    "2048",
                ),
                ("MCPBROKER__SERVER__BROKER__TIMEOUT", "9s"),
                (
                    "MCPBROKER__BROKER__VIRTUAL_MCP_SERVER__NAME",
                    "env-instance",
                ),
                (
                    "MCPBROKER__BROKER__VIRTUAL_MCP_SERVER__MANIFEST",
                    "manifest.yaml",
                ),
                ("MCPBROKER__RELAYER__TRANSPORT__TYPE", "connect"),
                (
                    "MCPBROKER__RELAYER__TRANSPORT__CONNECT__SERVER_ENDPOINT",
                    "http://127.0.0.1:8091",
                ),
                ("MCPBROKER__RELAYER__BACKENDS__WEST__KIND", "relay"),
                (
                    "MCPBROKER__RELAYER__BACKENDS__WEST__ENDPOINT",
                    "https://relay.example.org/mcp",
                ),
            ],
        )
        .unwrap();
        assert_eq!(config.server.api.bind.to_string(), "0.0.0.0:8090");
        assert_eq!(config.server.api.worker_threads, 3);
        assert_eq!(config.server.api.timeout.as_secs(), 45);
        assert_eq!(config.server.broker.bind.port(), 8082);
        assert_eq!(config.server.broker.response_max_message_bytes, 2048);
        assert_eq!(config.server.broker.timeout.as_secs(), 9);
        assert_eq!(config.broker.virtual_mcp_server.name, "env-instance");
        assert_eq!(
            config.broker.virtual_mcp_server.manifest,
            Path::new("manifest.yaml")
        );
        assert_eq!(
            config.relayer.transport.kind,
            super::super::TransportKind::Connect
        );
        assert_eq!(
            config.relayer.transport.connect.server_endpoint.as_deref(),
            Some("http://127.0.0.1:8091")
        );
        assert!(config.relayer.backends.contains_key("west"));
    }

    #[test]
    fn rejects_removed_paths_invalid_transport_and_mismatched_backends() {
        for (source, field) in [
            ("server: {request: {}}", "request"),
            ("server: {response: {}}", "response"),
            ("server: {performance: {}}", "performance"),
            ("server: {api: {api_http_bind: '127.0.0.1:8081'}}", "api_http_bind"),
            ("server: {broker: {service_name: old}}", "service_name"),
            ("server: {auth: {}}", "auth"),
            ("server: {mode: online}", "mode"),
            ("server: {deploy: {}}", "deploy"),
            ("server: {artifacts: {}}", "artifacts"),
            ("broker: {mode: online}", "mode"),
            ("relay: {}", "relay"),
            ("relayer: {auth: {}}", "auth"),
            ("relayer: {transport: {type: mqtt}}", "mqtt"),
            ("relayer: {transport: {file: {inbox_root_on_host: .}}}", "inbox_root_on_host"),
            ("relayer: {backends: {x: {kind: upstream, url: 'http://example.org', permissions: {}}}}", "permissions"),
            ("relayer: {backends: {x: {kind: relay, endpoint: 'https://example.org', auth_header: Authorization}}}", "auth_header"),
            ("relayer: {backends: {x: {kind: command, url: 'https://example.org'}}}", "url"),
        ] {
            let error = parse(source, Scope::ControlPlane, &[]).err().expect("invalid configuration");
            assert!(error.to_string().contains(field), "{source}: {error:#}");
        }
        let error = parse(
            "{}",
            Scope::ControlPlane,
            &[("MCPBROKER__SERVER__REQUEST__TIMEOUT", "5s")],
        )
        .err()
        .expect("reject legacy environment path");
        assert!(error.to_string().contains("request"));
        assert!(parse("{}", Scope::Instance, &[])
            .err()
            .unwrap()
            .to_string()
            .contains("broker.virtual_mcp_server.name"));
    }

    #[test]
    fn control_plane_reads_broker_settings_without_selecting_an_instance() {
        let config = parse(
            "broker: {virtual_mcp_server: {name: ignored}, settings: {mode: online}, deploy: {allowed_modes: [docker]}}",
            Scope::ControlPlane,
            &[("MCPBROKER__BROKER__VIRTUAL_MCP_SERVER__NAME", "also-ignored")],
        ).unwrap();
        assert!(config.broker.virtual_mcp_server.name.is_empty());
        assert!(config.broker.settings.mode == super::super::ServerMode::Online);
        assert_eq!(
            config.broker.deploy.allowed_modes,
            [crate::model::DeploymentMode::Docker]
        );
    }
}
