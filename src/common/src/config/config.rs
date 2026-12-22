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
    pub relay: RelayConfig,
    pub broker: BrokerConfig,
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
        let defaults = serde_yaml::to_value(Self::default())?;
        let parsed = (|| {
            let mut yaml: Value = serde_yaml::from_str(&source)?;
            if scope == Scope::Relay {
                if let Some(config) = super::relay::standalone(&yaml)? {
                    yaml = serde_yaml::to_value(config)?;
                }
            }
            let mut overrides: Vec<_> = std::env::vars()
                .filter(|(key, _)| key.starts_with(ENV_PREFIX))
                .collect();
            overrides.sort_by(|(left, _), (right, _)| left.cmp(right));
            for (key, raw) in overrides {
                let name = key.trim_start_matches(ENV_PREFIX);
                let path: Vec<_> = name.split("__").map(str::to_ascii_lowercase).collect();
                if scope == Scope::ControlPlane
                    && path.first().is_some_and(|segment| segment == "broker")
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
                insert_override(&mut yaml, &path, value)
                    .with_context(|| format!("override {key}"))?;
            }
            if scope == Scope::ControlPlane {
                if let Some(mapping) = yaml.as_mapping_mut() {
                    mapping.remove("broker");
                }
            }
            Ok::<_, anyhow::Error>(serde_yaml::from_value(yaml)?)
        })();
        parsed.with_context(|| format!("parse {}", path.display()))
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
