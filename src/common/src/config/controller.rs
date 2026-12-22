use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControllerConfig {
    pub namespace: String,
    pub api_url: String,
    pub api_token_env: Option<String>,
    pub api_token_file: Option<PathBuf>,
    pub api_required_scope: Option<String>,
    pub request_timeout_seconds: u64,
    pub reconcile_interval_seconds: u64,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            namespace: "default".into(),
            api_url: "http://127.0.0.1:8081".into(),
            api_token_env: None,
            api_token_file: None,
            api_required_scope: None,
            request_timeout_seconds: 90,
            reconcile_interval_seconds: 60,
        }
    }
}
