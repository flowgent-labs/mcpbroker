use std::time::Duration;

use anyhow::{Context, Result};
use mcp_broker_common::{auth::oidc::discover, cache::Cached};
use serde::Deserialize;

use super::client::Backend;

impl Backend {
    pub(super) async fn access_token(&self, client: &reqwest::Client) -> Result<Option<String>> {
        let cfg = &self.config.auth.oidc;
        if !cfg.enabled {
            return read_secret(
                self.config.auth.static_auth.web_token_env.as_deref(),
                self.config.auth.static_auth.web_token_file.as_deref(),
            )
            .await;
        }
        let mut cache = self.token.lock().await;
        if let Some(token) = cache.as_ref().and_then(Cached::get) {
            return Ok(Some(token.clone()));
        }
        let discovery = discover(client, &cfg.discovery_url).await?;
        let endpoint = discovery
            .token_endpoint
            .context("OIDC token endpoint is missing")?;
        let secret = read_secret(
            cfg.client_secret_env.as_deref(),
            cfg.client_secret_file.as_deref(),
        )
        .await?;
        let mut fields = vec![("grant_type", "client_credentials")];
        if !cfg.scopes.is_empty() {
            fields.push(("scope", &cfg.scopes));
        }
        let request = client.post(endpoint).basic_auth(&cfg.client_id, secret);
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
            expires_in: Option<u64>,
        }
        let token: Token = request
            .form(&fields)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let ttl = token.expires_in.unwrap_or(0).saturating_sub(10).min(3600);
        *cache = Some(Cached::new(
            token.access_token.clone(),
            Duration::from_secs(ttl),
        ));
        Ok(Some(token.access_token))
    }
}

pub(super) async fn read_secret(env: Option<&str>, file: Option<&str>) -> Result<Option<String>> {
    if let Some(path) = file {
        let value = tokio::fs::read_to_string(path)
            .await
            .with_context(|| format!("read credential file {path}"))?;
        return Ok(Some(value.trim_end_matches(['\r', '\n']).into()));
    }
    env.map(|env| {
        std::env::var(env).with_context(|| format!("read credential environment variable {env}"))
    })
    .transpose()
}
