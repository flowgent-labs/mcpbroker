use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactConfig {
    pub directory: PathBuf,
    pub signing_key: String,
    #[serde(default = "artifact_ttl", with = "humantime_serde")]
    pub ttl: Duration,
    #[serde(default = "artifact_limit")]
    pub max_bytes: u64,
}

fn artifact_ttl() -> Duration {
    Duration::from_secs(900)
}

fn artifact_limit() -> u64 {
    128 * 1024 * 1024
}
