use std::path::Path;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use super::{
    BrokerConfig, CacheConfig, LoggingConfig, MgmtConfig, RelayConfig, Secrets, ServerConfig,
    StorageConfig,
};

const ENV_PREFIX: &str = "MCPBROKER__";

#[derive(PartialEq, Eq)]
enum Scope {
    Runtime,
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
    pub broker: BrokerConfig,
    pub relayer: RelayConfig,
    #[serde(skip)]
    pub secrets: Secrets,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        Self::read(path, Scope::Runtime)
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
            let value = if path.last().is_some_and(|leaf| leaf == "secret_ref")
                || typed.is_some_and(Value::is_string)
                || raw.is_empty()
            {
                Value::String(raw)
            } else {
                serde_yaml::from_str(&raw).with_context(|| format!("invalid override {key}"))?
            };
            insert_override(&mut yaml, &path, value).with_context(|| format!("override {key}"))?;
        }
        let config: Self = serde_yaml::from_value(yaml)?;
        if config.broker.authguard_integration.enabled {
            ensure!(
                config.broker.controller.api_required_scope.is_none(),
                "AuthGuard RoleBindings replace broker.controller.api_required_scope in IAM mode"
            );
        }
        ensure!(
            config.logging.mcp_debug_max_bytes <= 4096,
            "logging.mcp_debug_max_bytes must not exceed 4096"
        );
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
        config
            .relayer
            .validate(config.broker.protocol.namespace_separator)?;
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
  protocol:
    namespace_separator: '__'
"#;
        let config = parse(
            source,
            Scope::Runtime,
            &[
                ("MCPBROKER__SERVER__API__BIND", "0.0.0.0:8090"),
                ("MCPBROKER__SERVER__API__WORKER_THREADS", "3"),
                (
                    "MCPBROKER__SERVER__BROKER__RESPONSE_MAX_MESSAGE_BYTES",
                    "2048",
                ),
                ("MCPBROKER__SERVER__BROKER__TIMEOUT", "9s"),
                ("MCPBROKER__SERVER__BROKER__WRITE_TIMEOUT", "650ms"),
                ("MCPBROKER__SERVER__BROKER__IDLE_TIMEOUT", "25s"),
                (
                    "MCPBROKER__CACHE__REDIS__SECRET_REF",
                    "FIXTURE_REDIS_PASSWORD",
                ),
                (
                    "MCPBROKER__BROKER__DEPLOY__WORKLOAD_SECRET_NAME",
                    "fixture-workload",
                ),
                ("MCPBROKER__BROKER__PROTOCOL__NAMESPACE_SEPARATOR", "_"),
                ("MCPBROKER__RELAYER__TRANSPORT__TYPE", "CONNECT"),
                (
                    "MCPBROKER__RELAYER__TRANSPORT__CONNECT__SERVER_ENDPOINT",
                    "http://127.0.0.1:8091",
                ),
                ("MCPBROKER__RELAYER__BACKENDS__WEST__KIND", "relay"),
                (
                    "MCPBROKER__RELAYER__BACKENDS__WEST__ENDPOINT",
                    "https://relay.example.org/mcp",
                ),
                ("MCPBROKER__RELAYER__BACKENDS__SONAR__KIND", "upstream"),
                (
                    "MCPBROKER__RELAYER__BACKENDS__SONAR__URL",
                    "https://sonar.example.org/mcp",
                ),
                ("MCPBROKER__RELAYER__BACKENDS__SONAR__SECRET_REF", "123"),
            ],
        )
        .unwrap();
        assert_eq!(config.server.api.bind.to_string(), "0.0.0.0:8090");
        assert_eq!(config.server.api.worker_threads, 3);
        assert_eq!(config.server.api.timeout.as_secs(), 45);
        assert_eq!(config.server.broker.bind.port(), 8082);
        assert_eq!(config.server.broker.response_max_message_bytes, 2048);
        assert_eq!(config.server.broker.timeout.as_secs(), 9);
        assert_eq!(config.server.broker.write_timeout.as_millis(), 650);
        assert_eq!(config.server.broker.idle_timeout.as_secs(), 25);
        assert_eq!(config.server.api.write_timeout.as_secs(), 60);
        assert_eq!(config.cache.redis.secret_ref, "FIXTURE_REDIS_PASSWORD");
        assert_eq!(
            config.broker.deploy.workload_secret_name,
            "fixture-workload"
        );
        assert_eq!(
            config.broker.protocol.namespace_separator,
            crate::model::NamespaceSeparator::Single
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
        assert!(matches!(
            &config.relayer.backends["sonar"],
            super::super::RelayBackend::Upstream(backend) if backend.secret_ref == "123"
        ));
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
            ("server: {tls: {private_key_base64: old}}", "private_key_base64"),
            ("cache: {redis: {password: old}}", "password"),
            ("storage: {postgres: {password: old}}", "password"),
            ("secret: {provider: Env}", "secret"),
            ("broker: {artifacts: {directory: /tmp, signing_key: old}}", "signing_key"),
            ("broker: {controller: {api_token_env: OLD}}", "api_token_env"),
            ("broker: {mode: online}", "mode"),
            ("broker: {settings: {manifests_dir: old}}", "settings"),
            ("broker: {virtual_mcp_server: {name: old}}", "virtual_mcp_server"),
            ("relayer: {namespace_separator: __}", "namespace_separator"),
            ("settings: {namespace_separator: __}", "settings"),
            ("broker: {protocol: {namespace_separator: '-'}}", "expected `_` or `__`"),
            ("relay: {}", "relay"),
            ("relayer: {auth: {}}", "auth"),
            ("relayer: {transport: {type: mqtt}}", "mqtt"),
            ("relayer: {transport: {type: file}}", "expected `FILE` or `CONNECT`"),
            ("relayer: {transport: {file: {encrypt_key: old}}}", "encrypt_key"),
            ("relayer: {transport: {file: {inbox_root_on_host: .}}}", "inbox_root_on_host"),
            ("relayer: {backends: {x: {kind: upstream, url: 'http://example.org', permissions: {}}}}", "permissions"),
            ("relayer: {backends: {x: {kind: relay, endpoint: 'https://example.org', auth_header: Authorization}}}", "auth_header"),
            ("relayer: {backends: {x: {kind: command, url: 'https://example.org'}}}", "url"),
        ] {
            let error = parse(source, Scope::Runtime, &[]).err().expect("invalid configuration");
            assert!(error.to_string().contains(field), "{source}: {error:#}");
        }
        let error = parse(
            "{}",
            Scope::Runtime,
            &[("MCPBROKER__SERVER__REQUEST__TIMEOUT", "5s")],
        )
        .err()
        .expect("reject legacy environment path");
        assert!(error.to_string().contains("request"));
        assert!(parse("{}", Scope::Runtime, &[]).is_ok());
    }

    #[test]
    fn loads_independent_broker_startup_and_access_controls() {
        let config = parse(
            "broker: {import_manifests_on_start: false, allow_local_commands: false, allowed_upstream_hosts: [], deploy: {allowed_modes: [docker]}}",
            Scope::Runtime,
            &[],
        )
        .unwrap();
        assert!(!config.broker.import_manifests_on_start);
        assert!(!config.broker.allow_local_commands);
        assert_eq!(config.broker.allowed_upstream_hosts, Some(vec![]));
        assert_eq!(
            config.broker.deploy.allowed_modes,
            [crate::model::DeploymentMode::Docker]
        );
    }
}
