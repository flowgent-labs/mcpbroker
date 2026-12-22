use std::{sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use crate::{cache::Cache, config::OidcConfig, model::url};

#[derive(Clone, Default)]
pub struct Identity(pub Map<String, Value>);

impl Identity {
    pub fn has_scope(&self, scope: &str) -> bool {
        ["scope", "scp"]
            .iter()
            .any(|claim| match self.0.get(*claim) {
                Some(Value::String(value)) => value.split_whitespace().any(|part| part == scope),
                Some(Value::Array(values)) => {
                    values.iter().any(|value| value.as_str() == Some(scope))
                }
                _ => false,
            })
    }
}

#[derive(Clone)]
pub struct ProtectedResource(pub String);

impl ProtectedResource {
    pub fn metadata_url(&self) -> Option<String> {
        let mut url = url(&self.0).ok()?;
        let path = format!("/.well-known/oauth-protected-resource{}", url.path());
        url.set_path(&path);
        url.set_query(None);
        Some(url.to_string())
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Discovery {
    pub issuer: String,
    pub jwks_uri: String,
    pub token_endpoint: Option<String>,
}

pub async fn discover(client: &reqwest::Client, discovery_url: &str) -> Result<Discovery> {
    let discovery: Discovery = client
        .get(url(discovery_url)?)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    url(&discovery.issuer)?;
    url(&discovery.jwks_uri)?;
    if let Some(token_endpoint) = &discovery.token_endpoint {
        url(token_endpoint)?;
    }
    Ok(discovery)
}

pub struct Authenticator {
    client: reqwest::Client,
    config: OidcConfig,
    cache: Cache,
    refresh: Mutex<()>,
}

impl Authenticator {
    pub fn new(config: OidcConfig, cache: Cache) -> Result<Arc<Self>> {
        if config.enabled {
            url(&config.discovery_url)?;
            ensure!(
                !config.audience.is_empty(),
                "server.auth.oidc.audience is required"
            );
        }
        Ok(Arc::new(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()?,
            config,
            cache,
            refresh: Mutex::new(()),
        }))
    }

    pub async fn discovery(&self) -> Result<Discovery> {
        Ok(self.keys().await?.0)
    }

    async fn keys(&self) -> Result<(Discovery, JwkSet)> {
        let _refresh = self.refresh.lock().await;
        let key = format!("oidc:jwks:v1:{}", self.config.discovery_url);
        match self.cache.get(&key).await {
            Ok(Some(data)) => match serde_json::from_slice(&data) {
                Ok(pair) => return Ok(pair),
                Err(error) => tracing::warn!(%error, "ignoring invalid cached OIDC metadata"),
            },
            Ok(None) => (),
            Err(error) => tracing::warn!(%error, "OIDC metadata cache read failed"),
        }
        let discovery = discover(&self.client, &self.config.discovery_url).await?;
        let jwks = self
            .client
            .get(&discovery.jwks_uri)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let pair = (discovery, jwks);
        if let Err(error) = self.cache.put(&key, serde_json::to_vec(&pair)?).await {
            tracing::warn!(%error, "OIDC metadata cache write failed");
        }
        Ok(pair)
    }

    async fn verify(&self, headers: &HeaderMap) -> Result<Identity> {
        let auth = headers
            .get(header::AUTHORIZATION)
            .context("bearer token required")?
            .to_str()?;
        let (scheme, token) = auth.split_once(' ').context("bearer token required")?;
        ensure!(
            scheme.eq_ignore_ascii_case("Bearer"),
            "bearer token required"
        );
        let token_header = decode_header(token)?;
        ensure!(
            matches!(
                token_header.alg,
                Algorithm::RS256
                    | Algorithm::RS384
                    | Algorithm::RS512
                    | Algorithm::PS256
                    | Algorithm::PS384
                    | Algorithm::PS512
                    | Algorithm::ES256
                    | Algorithm::ES384
                    | Algorithm::EdDSA
            ),
            "asymmetric JWT signing required"
        );
        let kid = token_header.kid.as_deref().context("JWT kid is required")?;
        let (discovery, jwks) = self.keys().await?;
        let jwk = jwks.find(kid).context("JWT key is unknown")?;
        let mut validation = Validation::new(token_header.alg);
        validation.set_issuer(&[&discovery.issuer]);
        validation.set_audience(&[&self.config.audience]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_nbf = true;
        validation.leeway = 5;
        let claims =
            decode::<Map<String, Value>>(token, &DecodingKey::from_jwk(jwk)?, &validation)?.claims;
        Ok(Identity(claims))
    }

    fn permitted(&self, identity: &Identity) -> bool {
        let scope = &self.config.required_scope;
        scope.is_empty() || identity.has_scope(scope)
    }
}

pub async fn authenticate(
    State(auth): State<Arc<Authenticator>>,
    mut request: Request,
    next: Next,
) -> Response {
    if !auth.config.enabled {
        return next.run(request).await;
    }
    let challenge = request
        .extensions()
        .get::<ProtectedResource>()
        .and_then(ProtectedResource::metadata_url)
        .and_then(|url| HeaderValue::from_str(&format!("Bearer resource_metadata=\"{url}\"")).ok())
        .unwrap_or_else(|| HeaderValue::from_static("Bearer"));
    match auth.verify(request.headers()).await {
        Ok(identity) if auth.permitted(&identity) => {
            request.extensions_mut().insert(identity);
            next.run(request).await
        }
        Ok(_) => (StatusCode::FORBIDDEN, "required scope is missing").into_response(),
        Err(error) => {
            tracing::debug!(%error, "bearer validation failed");
            let mut response =
                (StatusCode::UNAUTHORIZED, "valid bearer token required").into_response();
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, challenge);
            response
        }
    }
}

pub async fn metadata(auth: Arc<Authenticator>, resource: String) -> Response {
    if !auth.config.enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    match auth.discovery().await {
        Ok(discovery) => axum::Json(json!({
            "resource": resource,
            "authorization_servers":[discovery.issuer],
            "bearer_methods_supported":["header"]
        }))
        .into_response(),
        Err(error) => {
            tracing::warn!(%error, "OIDC discovery unavailable");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}
