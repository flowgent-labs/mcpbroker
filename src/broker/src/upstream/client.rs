use std::{collections::BTreeMap, time::Duration};

use anyhow::{ensure, Context, Result};
use mcp_broker_common::{
    auth::oidc::Identity,
    cache::Cached,
    config::ServerConfig,
    model::{url, HttpMiddleware, PoolPolicy, RetryPolicy, Upstream},
    route::response::collect_http,
    utils::json::string,
};
use reqwest::{header, Method, Url};
use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use super::{
    auth::read_secret,
    body::attach_body,
    pool::Pool,
    retry::{randomized, retry_after, should_retry},
};

pub struct HttpClient {
    client: reqwest::Client,
    upstreams: BTreeMap<String, Backend>,
    retry: BTreeMap<String, RetryPolicy>,
    max_bytes: usize,
    forward: Vec<String>,
}

pub(super) struct Backend {
    pub(super) config: Upstream,
    endpoint: Url,
    pub(super) token: Mutex<Option<Cached<String>>>,
    policies: BTreeMap<String, Pool>,
}

pub struct Reply {
    pub status: u16,
    pub headers: Map<String, Value>,
    pub body: Vec<u8>,
}

#[derive(Default)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
    pub content_type: Option<String>,
    pub pool: String,
    pub retry: String,
}

impl HttpClient {
    pub fn new(
        upstreams: &BTreeMap<String, Upstream>,
        middleware: &HttpMiddleware,
        config: &ServerConfig,
    ) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(
                (config.idle_timeout_seconds > 0)
                    .then(|| Duration::from_secs(config.idle_timeout_seconds)),
            )
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let upstreams = upstreams
            .iter()
            .map(|(name, upstream)| {
                Ok((
                    name.clone(),
                    Backend {
                        endpoint: url(&upstream.endpoint)?,
                        config: upstream.clone(),
                        token: Mutex::new(None),
                        policies: middleware
                            .http_client_pool
                            .iter()
                            .map(|(name, policy)| Ok((name.clone(), Pool::new(policy)?)))
                            .chain([Ok((
                                "default".into(),
                                Pool::new(&PoolPolicy {
                                    idle_conn_timeout: Duration::from_secs(
                                        config.idle_timeout_seconds,
                                    ),
                                    ..PoolPolicy::default()
                                })?,
                            ))])
                            .collect::<Result<_>>()?,
                    },
                ))
            })
            .collect::<Result<_>>()?;
        let mut forward = Vec::new();
        if config.auth.oidc.enabled && config.auth.oidc.enable_client_token_claim_forward {
            forward.extend(["sub".to_owned(), "email".to_owned()]);
            forward.extend(
                config
                    .auth
                    .oidc
                    .additional_client_token_claim_forward
                    .clone(),
            );
        }
        Ok(Self {
            client,
            upstreams,
            retry: middleware.retry.clone(),
            max_bytes: config.response.max_message_bytes,
            forward,
        })
    }

    pub async fn call(
        &self,
        upstream: &str,
        request: HttpRequest,
        identity: &Identity,
    ) -> Result<Reply> {
        let backend = self
            .upstreams
            .get(upstream)
            .with_context(|| format!("unknown upstream {upstream}"))?;
        let pool_name = if request.pool.is_empty() {
            "default"
        } else {
            &request.pool
        };
        let pool = backend
            .policies
            .get(pool_name)
            .with_context(|| format!("unknown HTTP pool {pool_name}"))?;
        let retry = self
            .retry
            .get(&request.retry)
            .filter(|policy| policy.max_retries > 0);
        let Some(policy) = retry else {
            return self.attempt(backend, pool, &request, identity).await;
        };
        let deadline = tokio::time::Instant::now() + policy.max_elapsed_time;
        let mut backoff = policy.initial_backoff;
        for attempt in 0..=policy.max_retries {
            let response =
                tokio::time::timeout_at(deadline, self.attempt(backend, pool, &request, identity))
                    .await
                    .context("HTTP retry budget exhausted")?;
            if attempt == policy.max_retries || !should_retry(policy, &response) {
                return response;
            }
            let mut pause = randomized(backoff, policy.jitter);
            if policy.respect_retry_after {
                if let Ok(reply) = &response {
                    if let Some(duration) = reply
                        .headers
                        .get("Retry-After")
                        .and_then(Value::as_str)
                        .and_then(retry_after)
                    {
                        pause = pause.max(duration);
                    }
                }
            }
            if pause >= deadline.saturating_duration_since(tokio::time::Instant::now()) {
                return response;
            }
            tokio::time::sleep(pause).await;
            backoff = Duration::from_secs_f64(
                (backoff.as_secs_f64() * policy.multiplier).min(policy.max_backoff.as_secs_f64()),
            );
        }
        anyhow::bail!("HTTP retry budget exhausted")
    }

    async fn attempt(
        &self,
        backend: &Backend,
        pool: &Pool,
        request: &HttpRequest,
        identity: &Identity,
    ) -> Result<Reply> {
        let _permit = pool.permits.acquire().await?;
        ensure!(
            request.path.starts_with('/')
                && !request.path.starts_with("//")
                && !request.path.contains(['\\', '#', '?']),
            "upstream path must be origin-relative"
        );
        let mut endpoint = backend.endpoint.clone();
        endpoint.set_path(&format!(
            "{}{}",
            endpoint.path().trim_end_matches('/'),
            request.path
        ));
        let method = Method::from_bytes(request.method.as_bytes())?;
        let mut builder = pool.client.request(method, endpoint).query(&request.query);
        for (name, value) in &request.headers {
            let name = header::HeaderName::from_bytes(name.as_bytes())?;
            ensure!(
                !matches!(
                    name.as_str(),
                    "host"
                        | "authorization"
                        | "proxy-authorization"
                        | "connection"
                        | "content-length"
                        | "transfer-encoding"
                        | "upgrade"
                ) && !name.as_str().starts_with("x-mcp-client-token-"),
                "protected upstream header {name}"
            );
            builder = builder.header(name, value);
        }
        for claim in &self.forward {
            if let Some(value) = identity.0.get(claim) {
                builder = builder.header(
                    format!("x-mcp-client-token-{}", claim.replace('_', "-")),
                    string(value),
                );
            }
        }
        if let Some(token) = backend.access_token(&self.client).await? {
            builder = builder.bearer_auth(token);
        }
        if let Some(cookie) = read_secret(
            backend.config.auth.static_auth.cookie_token_env.as_deref(),
            backend.config.auth.static_auth.cookie_token_file.as_deref(),
        )
        .await?
        {
            builder = builder.header(header::COOKIE, cookie);
        }
        let send = attach_body(
            builder,
            request.body.clone(),
            request.content_type.as_deref(),
        )?
        .send();
        let response = if pool.response_header_timeout.is_zero() {
            send.await?
        } else {
            tokio::time::timeout(pool.response_header_timeout, send).await??
        };
        let status = response.status().as_u16();
        let mut headers = Map::new();
        for name in response.headers().keys() {
            let key = name
                .as_str()
                .split('-')
                .map(|word| {
                    let mut chars = word.chars();
                    chars
                        .next()
                        .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join("-");
            let values: Vec<_> = response
                .headers()
                .get_all(name)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .collect();
            let value = match values.as_slice() {
                [] => json!(""),
                [value] => json!(value),
                _ => json!(values),
            };
            headers.insert(key, value);
        }
        let body = collect_http(response, self.max_bytes).await?;
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}
