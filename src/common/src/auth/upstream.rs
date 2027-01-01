use std::time::Duration;

use crate::{cache::Cached, config::Secrets, model::UpstreamAuth};
use anyhow::{Context, Result};

use super::oidc::discover;
use serde::Deserialize;
use tokio::sync::Mutex;

pub struct Credentials {
    auth: UpstreamAuth,
    secrets: Secrets,
    token: Mutex<Option<Cached<String>>>,
}

impl Credentials {
    pub fn new(auth: UpstreamAuth) -> Self {
        Self::with_secrets(auth, &Secrets::default())
    }

    pub fn with_secrets(auth: UpstreamAuth, secrets: &Secrets) -> Self {
        Self {
            auth,
            secrets: secrets.clone(),
            token: Mutex::new(None),
        }
    }

    pub async fn headers(&self, client: &reqwest::Client) -> Result<reqwest::header::HeaderMap> {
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
        if let Some(cookie) = self
            .read_secret(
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
            if let Some(token) = &self.auth.static_auth.token {
                return Ok(Some(token.clone()));
            }
            return self
                .read_secret(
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
        let secret = self
            .read_secret(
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
    async fn read_secret(&self, env: Option<&str>, file: Option<&str>) -> Result<Option<String>> {
        if let Some(path) = file {
            let value = tokio::fs::read_to_string(path)
                .await
                .with_context(|| format!("read credential file {path}"))?;
            return Ok(Some(value.trim_end_matches(['\r', '\n']).into()));
        }
        env.map(|env| self.secrets.resolve(env)).transpose()
    }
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
    async fn loads_static_backend_tokens_and_reference_credentials() {
        use crate::model::Backend;
        use serde_json::json;

        for (header, value, expected) in [
            ("Authorization", "Basic fixture", "Basic fixture"),
            ("Authorization", "fixture", "Bearer fixture"),
            ("Cookie", "session=fixture", "session=fixture"),
        ] {
            let backend: Backend = serde_json::from_value(json!({
                "name": "fixture", "kind": "api",
                "api": {"endpoint": "https://example.test"},
                "auth": {"static": {"tokenRef": "API_TOKEN", "header": header}},
            }))
            .unwrap();
            let secrets = Secrets::from_environment([("API_TOKEN".into(), value.into())].into());
            let credentials =
                Credentials::with_secrets(backend.http_auth().unwrap().clone(), &secrets);
            let headers = credentials.headers(&reqwest::Client::new()).await.unwrap();
            assert_eq!(headers[header], expected);
            assert!(headers[header].is_sensitive());
        }
        for token in ["Basic fixture", "Bearer fixture"] {
            let backend: Backend = serde_json::from_value(json!({
                "name": "fixture", "kind": "api", "api": {"endpoint": "https://example.test"},
                "auth": {"static": {"token": token}},
            }))
            .unwrap();
            let credentials = Credentials::new(backend.http_auth().unwrap().clone());
            let headers = credentials.headers(&reqwest::Client::new()).await.unwrap();
            assert_eq!(headers["authorization"], token);
            assert!(headers["authorization"].is_sensitive());
        }
        for obsolete in ["tokenEnv", "tokenFile", "cookieTokenRef", "cookieTokenFile"] {
            assert!(serde_json::from_value::<Backend>(json!({
                "name": "fixture", "kind": "api", "api": {"endpoint": "https://example.test"},
                "auth": {"static": {(obsolete): "fixture"}},
            }))
            .is_err());
        }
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
