use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    apm::{metrics::Metrics, trace},
    auth::oidc::Identity,
    config::{BrokerConfig, HttpRoleConfig},
    model::{
        relay_tool_name, rpc::JsonRpcRequest, url, BackendKind, ManifestSpec, NamespaceSeparator,
        PoolPolicy, RetryPolicy, StepSpec,
    },
    route::{
        mcp::{read_reply, successful, StreamableHttp},
        response::collect_http,
    },
    utils::json::string,
};
use reqwest::{header, Method, Url};
use serde_json::{json, Map, Value};

use super::{
    body::{attach_body, binary_response},
    pool::Pool,
    retry::{randomized, retry_after, should_retry},
    tunnel::Tunnel,
    Credentials,
};

pub struct HttpClient {
    client: reqwest::Client,
    upstreams: BTreeMap<String, Backend>,
    retry: BTreeMap<String, RetryPolicy>,
    max_bytes: usize,
    forward: Vec<String>,
    rpc_relays: BTreeMap<String, RpcRelay>,
    separator: NamespaceSeparator,
    metrics: Arc<Metrics>,
}

struct RpcRelay {
    backend_ref: String,
    via: Vec<String>,
    strip_meta: bool,
    endpoint: Option<String>,
}

pub(super) struct Backend {
    credentials: Credentials,
    session_forward: bool,
    endpoint: Url,
    policies: BTreeMap<String, Pool>,
    client: Option<reqwest::Client>,
    tunnel: Option<Tunnel>,
    strip_meta: bool,
}

pub struct Reply {
    pub status: u16,
    pub headers: Map<String, Value>,
    pub body: Vec<u8>,
}

#[derive(Default)]
pub struct HttpRequest {
    pub(crate) multipart_uploads: BTreeMap<String, crate::tfs::Upload>,
    pub(crate) body_upload: Option<crate::tfs::Upload>,
    pub(crate) binary_response_limit: Option<usize>,
    pub(crate) max_response_bytes: Option<usize>,
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
    pub content_type: Option<String>,
    pub pool: String,
    pub retry: String,
    pub session_id: Option<header::HeaderValue>,
}

impl HttpClient {
    pub fn new(
        spec: &ManifestSpec,
        http: &HttpRoleConfig,
        config: &BrokerConfig,
        secrets: &mcpbroker_common::config::Secrets,
        separator: NamespaceSeparator,
        metrics: Arc<Metrics>,
    ) -> Result<Self> {
        let builder = || {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .connect_timeout(Duration::from_secs(10))
                .pool_idle_timeout((!http.idle_timeout.is_zero()).then_some(http.idle_timeout))
                .redirect(reqwest::redirect::Policy::none())
        };
        let client = builder().build()?;
        let mut upstreams = spec.effective_upstreams()?;
        let mut rpc_relays = BTreeMap::new();
        for backend in &spec.backends {
            let name = &backend.name;
            if backend.kind == BackendKind::Relay {
                upstreams.insert(name.clone(), backend.relay_upstream()?);
            } else if backend.kind == BackendKind::Api {
                if let Some((peer, relay)) = spec.tunnel_relay(backend)? {
                    if !relay.uses_connect() {
                        rpc_relays.insert(
                            name.clone(),
                            RpcRelay {
                                backend_ref: peer.to_owned(),
                                via: backend.via.clone(),
                                strip_meta: backend.strip_meta.unwrap_or(true),
                                endpoint: (!backend.endpoint.is_empty())
                                    .then(|| backend.endpoint.clone()),
                            },
                        );
                    }
                }
            }
        }
        let middleware = &spec.middleware;
        let upstreams = upstreams
            .into_iter()
            .map(|(name, upstream)| {
                let backend = spec.backend(&name);
                let tls = backend.and_then(|backend| backend.tls.as_ref());
                let tunnel = if let Some(backend) = backend {
                    spec.tunnel_relay(backend)?
                        .filter(|(_, relay)| relay.uses_connect())
                        .map(|(_, relay)| Tunnel::new(relay, backend, secrets))
                        .transpose()?
                } else {
                    None
                };
                let tls_client = match backend {
                    Some(relay) if relay.kind == BackendKind::Relay && !relay.uses_connect() => {
                        Some(
                            relay
                                .relay_tunnel()?
                                .file_client(builder(), secrets)?
                                .build()?,
                        )
                    }
                    _ => tls
                        .map(|tls| {
                            tls.configure_with_secrets(builder(), secrets)?
                                .build()
                                .map_err(anyhow::Error::from)
                        })
                        .transpose()?,
                };
                let policies = middleware
                    .http_client_pool
                    .iter()
                    .map(|(name, policy)| Ok((name.clone(), Pool::new(policy, tls)?)))
                    .chain([Ok((
                        "default".into(),
                        Pool::new(
                            &PoolPolicy {
                                idle_conn_timeout: http.idle_timeout,
                                ..PoolPolicy::default()
                            },
                            tls,
                        )?,
                    ))])
                    .collect::<Result<_>>()?;
                Ok((
                    name,
                    Backend {
                        endpoint: url(&upstream.endpoint)?,
                        credentials: Credentials::with_secrets(upstream.auth, secrets),
                        session_forward: upstream.enable_mcp_session_forward,
                        client: tls_client,
                        policies,
                        tunnel,
                        strip_meta: backend.and_then(|item| item.strip_meta).unwrap_or(true),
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
            rpc_relays,
            separator,
            metrics,
        })
    }

    #[tracing::instrument(skip_all,name="backend.http",fields(mcp.backend=upstream,otel.kind="client"))]
    pub async fn call(
        &self,
        upstream: &str,
        request: &HttpRequest,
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
            return self.attempt(backend, pool, request, identity).await;
        };
        let deadline = tokio::time::Instant::now() + policy.max_elapsed_time;
        let mut backoff = policy.initial_backoff;
        for attempt in 0..=policy.max_retries {
            let response =
                tokio::time::timeout_at(deadline, self.attempt(backend, pool, request, identity))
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

    #[tracing::instrument(skip_all,name="backend.mcp",fields(mcp.backend=%spec.backend_ref,otel.kind="client"))]
    pub(crate) async fn call_mcp(
        &self,
        spec: &StepSpec,
        virtual_tool: &str,
        arguments: Map<String, Value>,
        meta: Option<&Map<String, Value>>,
        session_id: Option<&header::HeaderValue>,
    ) -> Result<Value> {
        let (timeout, max_reply) = spec.response_limits()?;
        let tool = if spec.tool.is_empty() {
            virtual_tool
        } else {
            &spec.tool
        };
        let (name, tool) = if let Some(relay) = self.rpc_relays.get(&spec.backend_ref) {
            (
                &relay.backend_ref,
                relay_tool_name(self.separator, &relay.via, &spec.backend_ref, tool),
            )
        } else {
            (&spec.backend_ref, tool.to_owned())
        };
        let backend = self.upstreams.get(name).context("unknown MCP backend")?;
        let tunnel = backend.tunnel.as_ref().map(|tunnel| tunnel.client());
        let tunnel = match tunnel {
            Some(client) => Some(client.await?),
            None => None,
        };
        let client = tunnel
            .as_ref()
            .or(backend.client.as_ref())
            .unwrap_or(&self.client);
        let strip_meta = self
            .rpc_relays
            .get(&spec.backend_ref)
            .map_or(backend.strip_meta, |relay| relay.strip_meta);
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
            headers = backend.credentials.headers(client).await?;
            if let Some(id) = session_id.filter(|_| backend.session_forward) {
                headers.insert("x-mcp-session-id", id.clone());
            }
            let transport = wire(headers.clone());
            session = Some(transport.initialize("mcpbroker").await?);
            let id = json!(uuid::Uuid::new_v4());
            let mut request = JsonRpcRequest::tool_call(id.clone(), tool, Value::Object(arguments));
            if let Some(endpoint) = self
                .rpc_relays
                .get(&spec.backend_ref)
                .and_then(|relay| relay.endpoint.as_deref())
            {
                request.set_relay_endpoint(endpoint);
            }
            if let Some(meta) = meta.filter(|_| !strip_meta) {
                request.params["_meta"] = Value::Object(meta.clone());
            }
            let response = transport.post(&request, session.as_ref()).await?;
            let result = successful(
                read_reply(response, Some(&id), transport.max_bytes)
                    .await?
                    .context("missing upstream MCP tool response")?,
            )?;
            ensure!(result["isError"] != true, "upstream reported a tool error");
            Ok(result)
        })
        .await;
        if let Some(session) = &session {
            wire(headers).close(session).await;
        }
        self.metrics
            .backend_call(outcome.as_ref().is_ok_and(|result| result.is_ok()));
        outcome.context("MCP upstream tool timed out")?
    }

    async fn attempt(
        &self,
        backend: &Backend,
        pool: &Pool,
        request: &HttpRequest,
        identity: &Identity,
    ) -> Result<Reply> {
        let reply = self.send(backend, pool, request, identity).await;
        self.metrics
            .backend_call(reply.as_ref().is_ok_and(|reply| reply.status < 400));
        reply
    }

    async fn send(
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
        let tunnel = match &backend.tunnel {
            Some(tunnel) => Some(tunnel.client().await?),
            None => None,
        };
        let client = tunnel.as_ref().unwrap_or(&pool.client);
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
                        | "x-mcp-session-id"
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
        if let Some(id) = request
            .session_id
            .as_ref()
            .filter(|_| backend.session_forward)
        {
            builder = builder.header("x-mcp-session-id", id.clone());
        }
        let credential_client = tunnel
            .as_ref()
            .or(backend.client.as_ref())
            .unwrap_or(&self.client);
        builder = builder.headers(backend.credentials.headers(credential_client).await?);
        let send = attach_body(builder.headers(trace::headers()), request)?.send();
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
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("application/octet-stream");
        let attachment = response.headers().contains_key(header::CONTENT_DISPOSITION);
        let max_bytes = request
            .binary_response_limit
            .filter(|_| response.status().is_success() && binary_response(content_type, attachment))
            .unwrap_or(self.max_bytes);
        let max_bytes = request
            .max_response_bytes
            .map_or(max_bytes, |limit| limit.min(max_bytes));
        let body = collect_http(response, max_bytes).await?;
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}
