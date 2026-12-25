use std::time::Duration;

use anyhow::{Context, Result};
use mcpbroker_common::{auth::oidc::discover, cache::Cached, model::UpstreamAuth};
use serde::Deserialize;
use tokio::sync::Mutex;

pub(crate) struct Credentials {
    auth: UpstreamAuth,
    token: Mutex<Option<Cached<String>>>,
}

impl Credentials {
    pub(crate) fn new(auth: UpstreamAuth) -> Self {
        Self {
            auth,
            token: Mutex::new(None),
        }
    }

    pub(crate) async fn headers(
        &self,
        client: &reqwest::Client,
    ) -> Result<reqwest::header::HeaderMap> {
        use reqwest::header::{self, HeaderName, HeaderValue};
        let mut headers = header::HeaderMap::new();
        let auth = &self.auth;
        if let Some(token) = self.access_token(client).await? {
            let name = auth
                .header
                .as_deref()
                .unwrap_or("authorization")
                .parse::<HeaderName>()?;
            anyhow::ensure!(
                !matches!(
                    name.as_str(),
                    "host"
                        | "content-type"
                        | "accept"
                        | "connection"
                        | "content-length"
                        | "transfer-encoding"
                        | "proxy-authorization"
                        | "mcp-session-id"
                        | "mcp-protocol-version"
                ),
                "backend credential header conflicts with the transport"
            );
            let value = if name == header::AUTHORIZATION {
                authorization_value(&token)
            } else {
                token
            };
            let mut value = HeaderValue::from_str(&value)?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        if let Some(cookie) = read_secret(
            auth.static_auth.cookie_token_env.as_deref(),
            auth.static_auth.cookie_token_file.as_deref(),
        )
        .await?
        {
            let mut value = HeaderValue::from_str(&cookie)?;
            value.set_sensitive(true);
            headers.insert(header::COOKIE, value);
        }
        Ok(headers)
    }

    async fn access_token(&self, client: &reqwest::Client) -> Result<Option<String>> {
        let cfg = &self.auth.oidc;
        if !cfg.enabled {
            return read_secret(
                self.auth
                    .env
                    .as_deref()
                    .or(self.auth.static_auth.web_token_env.as_deref()),
                self.auth.static_auth.web_token_file.as_deref(),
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

fn authorization_value(token: &str) -> String {
    let token = token.trim();
    let scheme = token.split_once(' ').map(|(scheme, _)| scheme);
    if token.is_empty()
        || scheme.is_some_and(|scheme| {
            scheme.eq_ignore_ascii_case("basic") || scheme.eq_ignore_ascii_case("bearer")
        })
    {
        token.to_owned()
    } else {
        format!("Bearer {token}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_basic_and_bearer_credentials() {
        assert_eq!(authorization_value("Basic fixture"), "Basic fixture");
        assert_eq!(authorization_value("bEaReR fixture"), "bEaReR fixture");
        assert_eq!(authorization_value("fixture"), "Bearer fixture");
    }

    #[tokio::test]
    async fn sends_basic_from_a_file_with_the_configured_cookie() {
        let root = tempfile::tempdir().unwrap();
        let token = root.path().join("token");
        let cookie = root.path().join("cookie");
        std::fs::write(&token, "Basic fixture\n").unwrap();
        std::fs::write(&cookie, "name=fixture\n").unwrap();
        let mut auth = UpstreamAuth::default();
        auth.static_auth.web_token_file = Some(token.to_string_lossy().into_owned());
        auth.static_auth.cookie_token_file = Some(cookie.to_string_lossy().into_owned());
        let credentials = Credentials::new(auth);
        let headers = credentials.headers(&reqwest::Client::new()).await.unwrap();
        assert_eq!(headers["authorization"], "Basic fixture");
        assert!(headers["authorization"].is_sensitive());
        assert_eq!(headers["cookie"], "name=fixture");
        assert!(headers["cookie"].is_sensitive());
    }
}
