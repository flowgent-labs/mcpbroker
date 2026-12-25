use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Upstream {
    pub endpoint: String,
    #[serde(default = "super::tool::enabled")]
    pub enable_mcp_session_forward: bool,
    #[serde(default)]
    pub auth: UpstreamAuth,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpstreamAuth {
    pub oidc: UpstreamOidc,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    #[serde(rename = "static")]
    pub static_auth: StaticAuth,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StaticAuth {
    pub web_token_env: Option<String>,
    pub web_token_file: Option<String>,
    pub cookie_token_env: Option<String>,
    pub cookie_token_file: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpstreamOidc {
    pub enabled: bool,
    pub discovery_url: String,
    pub client_id: String,
    pub client_secret_env: Option<String>,
    pub client_secret_file: Option<String>,
    pub scopes: String,
}

pub fn url(value: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value).context("invalid HTTP URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "HTTP URL must have a host and no embedded credentials or fragment"
    );
    Ok(url)
}
