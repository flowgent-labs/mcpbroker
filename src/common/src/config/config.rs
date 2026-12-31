use std::{collections::BTreeMap, path::Path};

use ::config::Source as _;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use super::{
    BrokerConfig, CacheConfig, ControllerConfig, LoggingConfig, MgmtConfig, RelayConfig, Secrets,
    ServerConfig, StorageConfig,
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
    pub controller: ControllerConfig,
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
                insert_override(&mut yaml, &Value::Null, &["relayer", "bridge"], bridge)?;
            }
        }
        let environment = environment.into_iter().collect::<BTreeMap<_, _>>();
        apply_environment(&mut yaml, &environment)?;
        let mut config = Self::from_yaml(yaml)?;
        config.secrets = Secrets::from_environment(environment);
        Ok(config)
    }

    pub fn load_vms_secret(self, reference: &str) -> Result<Self> {
        let expected = self.broker.secret_path(reference)?;
        let directory = self.broker.secret_dir.clone();
        let file = expected
            .file_name()
            .context("invalid VMS secret file name")?;
        let path = std::fs::read_dir(&directory)
            .with_context(|| format!("scan VMS secret directory {}", directory.display()))?
            .find_map(|entry| match entry {
                Ok(entry) if entry.file_name() == file && entry.path().is_file() => {
                    Some(Ok(entry.path()))
                }
                Ok(_) => None,
                Err(error) => Some(Err(error)),
            })
            .transpose()?
            .with_context(|| format!("VMS secret file {} is missing", expected.display()))?;
        self.load_secret_file(&path)
    }

    pub fn load_secret_file(self, path: &Path) -> Result<Self> {
        let entries = dotenvy::from_path_iter(path)
            .map_err(|_| anyhow::anyhow!("open VMS secret file {}", path.display()))?
            .collect::<std::result::Result<BTreeMap<_, _>, _>>()
            .map_err(|_| anyhow::anyhow!("invalid dotenv in VMS secret file {}", path.display()))?;
        let mut yaml = serde_yaml::to_value(&self)?;
        yaml["broker"]["master_key"] = Value::String(self.broker.master_key.clone());
        apply_environment(&mut yaml, &entries)
            .map_err(|_| anyhow::anyhow!("invalid configuration override in VMS secret file"))?;
        let mut config = Self::from_yaml(yaml)
            .map_err(|_| anyhow::anyhow!("invalid configuration in VMS secret file"))?;
        config.secrets = self.secrets.overlay(&entries);
        Ok(config)
    }

    fn from_yaml(yaml: Value) -> Result<Self> {
        let config: Self = serde_yaml::from_value(yaml)?;
        crate::storage::validate_master_key(&config.broker.master_key)?;
        if config.broker.authguard_integration.enabled {
            ensure!(
                config.controller.api_required_scope.is_none(),
                "AuthGuard RoleBindings replace controller.api_required_scope in IAM mode"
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
        config.broker.deploy.validate()?;
        config.controller.validate()?;
        config
            .relayer
            .validate(config.broker.protocol.namespace_separator)?;
        Ok(config)
    }
}

fn apply_environment(yaml: &mut Value, environment: &BTreeMap<String, String>) -> Result<()> {
    let defaults = serde_yaml::to_value(Config::default())?;
    let mut source = ::config::Map::new();
    for (name, value) in environment {
        if name.split_once("__").is_some_and(|(section, _)| {
            matches!(
                section,
                "BROKER"
                    | "SERVER"
                    | "MGMT"
                    | "LOGGING"
                    | "CACHE"
                    | "STORAGE"
                    | "RELAYER"
                    | "CONTROLLER"
            )
        }) {
            source.insert(format!("{ENV_PREFIX}{name}"), value.clone());
        }
    }
    for (name, value) in environment
        .iter()
        .filter(|(name, _)| name.starts_with(ENV_PREFIX))
    {
        source.insert(name.clone(), value.clone());
    }
    let values = ::config::Environment::with_prefix("MCPBROKER")
        .separator("__")
        .source(Some(source))
        .collect()?;
    for (name, raw) in values.into_iter().collect::<BTreeMap<_, _>>() {
        let path = name.split('.').collect::<Vec<_>>();
        ensure!(
            !path.iter().any(|part| part.is_empty()),
            "invalid configuration override {name}"
        );
        let typed = path
            .iter()
            .try_fold(&*yaml, |node, part| lookup(node, part))
            .or_else(|| {
                path.iter()
                    .try_fold(&defaults, |node, part| lookup(node, part))
            });
        let raw = raw.into_string()?;
        let value = if matches!(path.last(), Some(&"secret_ref" | &"master_key"))
            || typed.is_some_and(Value::is_string)
            || raw.is_empty()
        {
            Value::String(raw)
        } else {
            serde_yaml::from_str(&raw).with_context(|| format!("invalid override {name}"))?
        };
        insert_override(yaml, &defaults, &path, value)
            .with_context(|| format!("override {name}"))?;
    }
    Ok(())
}

fn lookup<'a>(node: &'a Value, part: &str) -> Option<&'a Value> {
    if node.is_sequence() {
        node.get(part.parse::<usize>().ok()?)
    } else {
        node.get(part)
    }
}

fn insert_override(root: &mut Value, defaults: &Value, path: &[&str], value: Value) -> Result<()> {
    let Some((part, rest)) = path.split_first() else {
        *root = value;
        return Ok(());
    };
    let child = if root.is_sequence() || (root.is_null() && part.parse::<usize>().is_ok()) {
        let index = part.parse::<usize>().context("expected an array index")?;
        ensure!(index < 4096, "configuration array index exceeds the limit");
        if root.is_null() {
            *root = defaults
                .as_sequence()
                .cloned()
                .map_or_else(|| Value::Sequence(Vec::new()), Value::Sequence);
        }
        let sequence = root.as_sequence_mut().context("expected an array")?;
        if sequence.len() <= index {
            sequence.resize(index + 1, Value::Null);
        }
        &mut sequence[index]
    } else {
        if root.is_null() {
            *root = Value::Mapping(serde_yaml::Mapping::new());
        }
        root.as_mapping_mut()
            .context("expected a mapping")?
            .entry(Value::String((*part).into()))
            .or_insert(Value::Null)
    };
    insert_override(
        child,
        lookup(defaults, part).unwrap_or(&Value::Null),
        rest,
        value,
    )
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
                    "BROKER__DEPLOY__KUBERNETES__WORKLOAD_SECRET_NAME",
                    "fixture-workload",
                ),
                ("MCPBROKER__BROKER__PROTOCOL__NAMESPACE_SEPARATOR", "_"),
                ("CONTROLLER__WATCH_NAMESPACES__0", "testing"),
                ("CONTROLLER__RECONCILE__RETRY_BACKOFF", "2s"),
                (
                    "MCPBROKER__RELAYER__BACKENDS__ALLOW_DYNAMIC_SERVICE_ROUTING",
                    "true",
                ),
                ("MCPBROKER__RELAYER__BACKENDS__SERVICES__0__NAME", "west"),
                ("MCPBROKER__RELAYER__BACKENDS__SERVICES__0__KIND", "relay"),
                (
                    "MCPBROKER__RELAYER__BACKENDS__SERVICES__0__ENDPOINT",
                    "https://relay.example.org/mcp",
                ),
                ("MCPBROKER__RELAYER__BACKENDS__SERVICES__1__NAME", "sonar"),
                ("MCPBROKER__RELAYER__BACKENDS__SERVICES__1__KIND", "api"),
                (
                    "MCPBROKER__RELAYER__BACKENDS__SERVICES__1__ENDPOINT",
                    "https://sonar.example.org/mcp",
                ),
                (
                    "MCPBROKER__RELAYER__BACKENDS__SERVICES__1__SECRET_REF",
                    "123",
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
        assert_eq!(config.server.broker.write_timeout.as_millis(), 650);
        assert_eq!(config.server.broker.idle_timeout.as_secs(), 25);
        assert_eq!(config.server.api.write_timeout.as_secs(), 60);
        assert_eq!(config.cache.redis.secret_ref, "FIXTURE_REDIS_PASSWORD");
        assert_eq!(
            config.broker.deploy.kubernetes.workload_secret_name,
            "fixture-workload"
        );
        assert_eq!(
            config.broker.protocol.namespace_separator,
            crate::model::NamespaceSeparator::Single
        );
        assert_eq!(config.controller.watch_namespaces, ["testing"]);
        assert_eq!(config.controller.reconcile.retry_backoff.as_secs(), 2);
        assert!(config.relayer.backends.allow_dynamic_service_routing);
        assert!(config.relayer.backends.services.contains_key("west"));
        assert!(matches!(
            &config.relayer.backends.services["sonar"],
            super::super::RelayBackend::Api(backend) if backend.secret_ref == "123"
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
            ("controller: {api_token_env: OLD}", "api_token_env"),
            ("broker: {mode: online}", "mode"),
            ("broker: {settings: {manifests_dir: old}}", "settings"),
            ("broker: {virtual_mcp_server: {name: old}}", "virtual_mcp_server"),
            ("relayer: {namespace_separator: __}", "namespace_separator"),
            ("settings: {namespace_separator: __}", "settings"),
            ("broker: {protocol: {namespace_separator: '-'}}", "expected `_` or `__`"),
            ("relay: {}", "relay"),
            ("relayer: {auth: {}}", "auth"),
            ("relayer: {transport: {type: FILE}}", "transport"),
            ("broker: {secret_mount_dir: /old}", "secret_mount_dir"),
            ("broker: {deploy: {state_dir: /old}}", "state_dir"),
            ("broker: {deploy: {workload_env: []}}", "workload_env"),
            ("broker: {deploy: {kubernetes: {ingress: traefik}}}", "traefik"),
            ("relayer: {backends: {services: [{name: x, kind: api, endpoint: 'http://example.org', permissions: {}}]}}", "permissions"),
            ("relayer: {backends: {services: [{name: x, kind: relay, endpoint: 'https://example.org', auth_header: Authorization}]}}", "auth_header"),
            ("relayer: {backends: {services: [{name: x, kind: command, url: 'https://example.org'}]}}", "url"),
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
            "broker: {import_manifests_on_start: false, allow_local_commands: false, allowed_upstream_hosts: [], deploy: {mode: docker}}",
            Scope::Runtime,
            &[],
        )
        .unwrap();
        assert!(!config.broker.import_manifests_on_start);
        assert!(!config.broker.allow_local_commands);
        assert_eq!(config.broker.allowed_upstream_hosts, Some(vec![]));
        assert_eq!(
            config.broker.deploy.mode,
            crate::model::DeploymentMode::Docker
        );
    }
}
