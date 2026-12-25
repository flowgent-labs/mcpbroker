use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

use super::{url, Upstream, UpstreamAuth};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Backend {
    pub kind: BackendKind,
    #[serde(alias = "url")]
    pub endpoint: String,
    pub auth: UpstreamAuth,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_mcp_session_forward: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_env: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_protocol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_executables: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_envs: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_max_bytes: Option<usize>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    #[default]
    Upstream,
    Relay,
    Command,
}

impl Backend {
    pub fn upstream(&self) -> Result<Upstream> {
        url(&self.endpoint)?;
        let mut auth = self.auth.clone();
        auth.header = auth.header.or_else(|| self.auth_header.clone());
        auth.env = auth.env.or_else(|| self.auth_env.clone());
        if let Some(name) = &auth.header {
            let header = reqwest::header::HeaderName::from_bytes(name.as_bytes())?;
            ensure!(
                !matches!(
                    header.as_str(),
                    "host"
                        | "content-type"
                        | "content-length"
                        | "accept"
                        | "connection"
                        | "transfer-encoding"
                        | "proxy-authorization"
                        | "mcp-session-id"
                        | "mcp-protocol-version"
                ),
                "backend authentication header conflicts with the transport"
            );
        }
        Ok(Upstream {
            endpoint: self.endpoint.clone(),
            enable_mcp_session_forward: self.enable_mcp_session_forward.unwrap_or(true),
            auth,
        })
    }
}

pub const RELAY_NAMESPACE_SEPARATOR: &str = "__";

pub fn relay_tool_name(hops: &[String], backend: &str, tool: &str) -> String {
    hops.iter()
        .map(String::as_str)
        .chain([backend, tool])
        .collect::<Vec<_>>()
        .join(RELAY_NAMESPACE_SEPARATOR)
}

pub fn namespace_separator(raw: &str) -> Result<&str> {
    let value = if raw.is_empty() {
        RELAY_NAMESPACE_SEPARATOR
    } else {
        raw
    };
    ensure!(
        matches!(value, "_" | "__"),
        "namespace_separator must be _ or __"
    );
    Ok(value)
}

pub fn validate_namespace(name: &str, separator: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.contains(separator)
            && !name.ends_with('_')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)),
        "invalid backend namespace {name}"
    );
    Ok(())
}
