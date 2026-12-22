use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecretConfig {
    pub provider: SecretProvider,
    pub env: EnvSecrets,
    pub file: FileSecrets,
    pub kubernetes: KubernetesSecrets,
    pub workload_env: Vec<String>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub enum SecretProvider {
    #[default]
    Env,
    File,
    Kubernetes,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvSecrets {
    pub prefix: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileSecrets {
    pub directory: PathBuf,
}

impl Default for FileSecrets {
    fn default() -> Self {
        Self {
            directory: "etc/secrets".into(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct KubernetesSecrets {
    pub mount_path: PathBuf,
    pub workload_env_secret: Option<String>,
}

impl Default for KubernetesSecrets {
    fn default() -> Self {
        Self {
            mount_path: "/var/run/secrets/mcp-broker".into(),
            workload_env_secret: None,
        }
    }
}

impl SecretConfig {
    pub fn resolve(&self, value: &str) -> Result<String> {
        let Some(reference) = value
            .strip_prefix("${")
            .and_then(|name| name.strip_suffix('}'))
        else {
            return Ok(value.into());
        };
        ensure!(
            !reference.is_empty()
                && reference != "."
                && reference != ".."
                && reference
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
            "invalid secret reference"
        );
        match self.provider {
            SecretProvider::Env => {
                let name = format!("{}{reference}", self.env.prefix);
                std::env::var(&name)
                    .with_context(|| format!("resolve environment secret {reference}"))
            }
            SecretProvider::File => read_secret(&self.file.directory, reference),
            SecretProvider::Kubernetes => read_secret(&self.kubernetes.mount_path, reference),
        }
    }
}

fn read_secret(directory: &Path, reference: &str) -> Result<String> {
    let content = std::fs::read_to_string(directory.join(reference))
        .with_context(|| format!("resolve mounted secret {reference}"))?;
    Ok(content.trim_end_matches(['\r', '\n']).into())
}
