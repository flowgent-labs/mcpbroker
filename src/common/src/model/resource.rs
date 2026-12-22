use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

use super::{validate_name, Manifest};

pub const MIGRATION_OWNER: &str = "migration";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KubernetesOwner {
    pub namespace: String,
    pub uid: String,
}

impl KubernetesOwner {
    pub fn key(&self) -> Result<String> {
        validate_name(&self.namespace)?;
        ensure!(
            !self.uid.is_empty()
                && self.uid.len() <= 128
                && self
                    .uid
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
            "invalid Kubernetes resource UID"
        );
        Ok(format!("kubernetes:{}/{}", self.namespace, self.uid))
    }

    pub fn matches_namespace(&self, key: &str) -> bool {
        key.strip_prefix("kubernetes:")
            .and_then(|key| key.split_once('/'))
            .is_some_and(|(namespace, _)| namespace == self.namespace)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyResource {
    pub owner: KubernetesOwner,
    pub generation: i64,
    pub manifest: Manifest,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedResource {
    pub endpoint: Option<String>,
}
