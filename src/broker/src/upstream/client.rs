use std::{collections::BTreeMap, time::Duration};

use anyhow::{ensure, Context, Result};
use mcp_broker_common::{
    auth::oidc::Identity,
    cache::Cached,
    config::{BrokerConfig, HttpRoleConfig},
    model::{
        relay_tool_name, rpc::JsonRpcRequest, url, BackendKind, ManifestSpec, PoolPolicy,
        RetryPolicy, StepSpec, Upstream, RELAY_NAMESPACE_SEPARATOR,
    },
    route::{
        mcp::{read_reply, successful, StreamableHttp},
        response::collect_http,
    },
    utils::json::string,
};
use reqwest::{header, Method, Url};
use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use super::{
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
    connect: BTreeMap<String, reqwest::Client>,
}

pub(super) struct Backend {
    pub(super) config: Upstream,
    endpoint: Url,
    pub(super) token: Mutex<Option<Cached<String>>>,
    policies: BTreeMap<String, Pool>,
    tunnel: Option<reqwest::Client>,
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
    pub fn new(spec: &ManifestSpec, http: &HttpRoleConfig, config: &BrokerConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(
                (config.settings.idle_timeout_seconds > 0)
                    .then(|| Duration::from_secs(config.settings.idle_timeout_seconds)),
            )
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let mut connect = BTreeMap::new();
        for (name, backend) in &spec.backends {
            if backend.kind == BackendKind::Relay
                && backend.relay_protocol.as_deref() == Some("connect")
            {
                let configured = reqwest::Proxy::https(&backend.endpoint)?;
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .https_only(true)
                    .tls_built_in_native_certs(true)
                    .proxy(configured)
                    .connect_timeout(Duration::from_secs(10))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()?;
                connect.insert(name.clone(), client);
            }
        }
        let middleware = &spec.middleware;
        let upstreams = spec
            .effective_upstreams()?
            .iter()
            .map(|(name, upstream)| {
                Ok((
                    name.clone(),
                    Backend {
                        endpoint: url(&upstream.endpoint)?,
                        config: upstream.clone(),
                        token: Mutex::new(None),
                        tunnel: spec
                            .backends
                            .get(name)
                            .and_then(|upstream| upstream.relay.as_ref())
                            .map(|relay| {
                                connect.get(relay).cloned().context("unknown CONNECT relay")
                            })
                            .transpose()?,
                        policies: middleware
                            .http_client_pool
                            .iter()
                            .map(|(name, policy)| Ok((name.clone(), Pool::new(policy)?)))
                            .chain([Ok((
                                "default".into(),
                                Pool::new(&PoolPolicy {
                                    idle_conn_timeout: Duration::from_secs(
                                        config.settings.idle_timeout_seconds,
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
            max_bytes: http.response_max_message_bytes,
            forward,
            connect,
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

    pub(crate) async fn call_mcp(
        &self,
        spec: &StepSpec,
        arguments: Map<String, Value>,
    ) -> Result<Value> {
        let (timeout, max_reply) = spec.proxy_limits()?;
        let tunnel = self.connect.get(&spec.relay);
        let rpc_relay = !spec.relay.is_empty() && tunnel.is_none();
        let (name, tool) = if rpc_relay {
            (
                &spec.relay,
                relay_tool_name(&spec.via, &spec.upstream, &spec.tool),
            )
        } else {
            (&spec.upstream, spec.tool.clone())
        };
        let backend = self.upstreams.get(name).context("unknown MCP upstream")?;
        let client = tunnel.or(backend.tunnel.as_ref()).unwrap_or(&self.client);
        let mut headers = header::HeaderMap::new();
        let mut session = None;
        let wire = |headers| StreamableHttp {
            client,
            endpoint: &backend.endpoint,
            max_bytes: max_reply.min(self.max_bytes),
            timeout: Some(timeout),
            headers,
        };
        let outcome = tokio::time::timeout(timeout, async {
            headers = backend.credentials(client).await?;
            let transport = wire(headers.clone());
            session = Some(transport.initialize("mcp-broker").await?);
            let id = json!(uuid::Uuid::new_v4());
            let request = JsonRpcRequest::tool_call(id.clone(), tool, Value::Object(arguments));
            let response = transport.post(&request, session.as_ref()).await?;
            let result = successful(
                read_reply(response, Some(&id), transport.max_bytes)
                    .await?
                    .context("missing upstream MCP tool response")?,
            )?;
            ensure!(
                result.get("content").is_some_and(Value::is_array),
                "upstream returned an invalid tool result"
            );
            ensure!(result["isError"] != true, "upstream reported a tool error");
            Ok(json!({"content":result["content"],"structuredContent":result["structuredContent"]}))
        })
        .await;
        if let Some(session) = &session {
            wire(headers).close(session).await;
        }
        outcome.context("MCP upstream tool timed out")?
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
        let client = backend.tunnel.as_ref().unwrap_or(&pool.client);
        let mut builder = client.request(method, endpoint).query(&request.query);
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
        let credential_client = backend.tunnel.as_ref().unwrap_or(&self.client);
        builder = builder.headers(backend.credentials(credential_client).await?);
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
