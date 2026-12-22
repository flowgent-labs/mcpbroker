use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use futures::StreamExt;
use reqwest::{header, Method, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use uuid::Uuid;

use mcp_broker_common::{
    config::{RelayUpstream, RelayUpstreamConfig},
    model::{
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse, RpcError},
        url,
    },
};

const VERSION: &str = "2025-11-25";
const MAX_SESSION_IDS: usize = 4096;
const MAX_REPLY: usize = 8 * 1024 * 1024;

pub struct Upstreams {
    client: reqwest::Client,
    routes: BTreeMap<String, Route>,
    timeout: Duration,
}

struct Route {
    url: reqwest::Url,
    authorization: Option<(header::HeaderName, header::HeaderValue)>,
    strip_meta: bool,
    session: Mutex<Option<Session>>,
}

struct Session {
    id: Option<header::HeaderValue>,
    version: String,
    used_ids: HashSet<[u8; 32]>,
}

impl Upstreams {
    pub fn new(config: &RelayUpstreamConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let routes = config
            .targets
            .iter()
            .map(|(name, target)| Ok((name.clone(), Route::new(target, config.strip_meta)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            client,
            routes,
            timeout: config.timeout,
        })
    }

    pub async fn call(&self, mut request: JsonRpcRequest) -> std::result::Result<Value, RpcError> {
        let name = request.params["_meta"]["upstream"]
            .as_str()
            .ok_or_else(|| RpcError::new(-32602, "params._meta.upstream is required"))?;
        let route = self
            .routes
            .get(name)
            .ok_or_else(|| RpcError::new(-32602, "unknown upstream"))?;
        if route.strip_meta {
            if let Some(meta) = request.params["_meta"].as_object_mut() {
                meta.remove("upstream");
            }
        }
        match tokio::time::timeout(self.timeout, route.call(&self.client, &request)).await {
            Ok(Ok(Some(response))) => response.into_result(),
            Ok(Ok(None)) => Ok(Value::Null),
            Err(_) => Err(RpcError::new(-32000, "upstream MCP request timed out")),
            Ok(Err(error)) => {
                tracing::warn!(upstream = %route.url, %error, "MCP relay upstream failed");
                Err(RpcError::new(-32000, "upstream MCP request failed"))
            }
        }
    }
}

impl Route {
    fn new(config: &RelayUpstream, strip_meta: bool) -> Result<Self> {
        let name = header::HeaderName::from_bytes(config.auth_header.as_bytes())?;
        ensure!(
            !matches!(
                name.as_str(),
                "host" | "content-type" | "accept" | "mcp-session-id" | "mcp-protocol-version"
            ),
            "upstream.auth_header conflicts with the MCP transport"
        );
        ensure!(
            config.auth_env.is_none() || config.auth_value.is_none(),
            "set only one upstream authentication source"
        );
        let secret = match &config.auth_env {
            Some(env) => Some(
                std::env::var(env)
                    .with_context(|| format!("read relay upstream credential {env}"))?,
            ),
            None => config.auth_value.clone(),
        };
        let authorization = secret
            .map(|secret| -> Result<_> {
                ensure!(!secret.is_empty(), "upstream authentication value is empty");
                let mut value = header::HeaderValue::from_str(&secret)?;
                value.set_sensitive(true);
                Ok((name, value))
            })
            .transpose()?;
        Ok(Self {
            url: url(&config.url)?,
            authorization,
            strip_meta: config.strip_meta.unwrap_or(strip_meta),
            session: Mutex::new(None),
        })
    }

    async fn call(
        &self,
        client: &reqwest::Client,
        request: &JsonRpcRequest,
    ) -> Result<Option<JsonRpcResponse>> {
        let mut session = self.session.lock().await;
        let request_key = request
            .id
            .as_ref()
            .and_then(id_key)
            .map(|key| <[u8; 32]>::from(Sha256::digest(key)));
        if let Some(current) = session.as_ref() {
            if request_key.is_some_and(|key| {
                current.used_ids.contains(&key) || current.used_ids.len() >= MAX_SESSION_IDS
            }) {
                if current.id.is_some() {
                    let _ = self
                        .request(client, Method::DELETE, Some(current))
                        .timeout(Duration::from_secs(1))
                        .send()
                        .await;
                }
                *session = None;
            }
        }
        for _ in 0..2 {
            if session.is_none() {
                *session = Some(self.initialize(client).await?);
            }
            if let (Some(current), Some(key)) = (session.as_mut(), request_key) {
                current.used_ids.insert(key);
            }
            let response = self.post(client, request, session.as_ref()).await?;
            if response.status() == StatusCode::NOT_FOUND
                && session.as_ref().is_some_and(|current| current.id.is_some())
            {
                *session = None;
                continue;
            }
            return read_reply(response, request.id.as_ref()).await;
        }
        anyhow::bail!("upstream MCP session expired")
    }

    async fn initialize(&self, client: &reqwest::Client) -> Result<Session> {
        let id = json!(Uuid::new_v4());
        let request = JsonRpcRequest::new(
            Some(id.clone()),
            "initialize",
            json!({
                "protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"mcp-broker-relay","version":env!("CARGO_PKG_VERSION")}
            }),
        );
        let response = self.post(client, &request, None).await?;
        let session_id = response.headers().get("mcp-session-id").cloned();
        let result = read_reply(response, Some(&id))
            .await?
            .context("missing initialize response")?
            .into_result()?;
        let version = result["protocolVersion"]
            .as_str()
            .filter(|value| {
                ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"].contains(value)
            })
            .context("unsupported upstream protocol version")?
            .into();
        let session = Session {
            id: session_id,
            version,
            used_ids: HashSet::new(),
        };
        let notification = JsonRpcRequest::new(None, "notifications/initialized", Value::Null);
        read_reply(
            self.post(client, &notification, Some(&session)).await?,
            None,
        )
        .await?;
        Ok(session)
    }

    async fn post(
        &self,
        client: &reqwest::Client,
        request: &JsonRpcRequest,
        session: Option<&Session>,
    ) -> Result<reqwest::Response> {
        Ok(self
            .request(client, Method::POST, session)
            .json(request)
            .send()
            .await?)
    }

    fn request(
        &self,
        client: &reqwest::Client,
        method: Method,
        session: Option<&Session>,
    ) -> reqwest::RequestBuilder {
        let mut builder = client
            .request(method, self.url.clone())
            .header(header::ACCEPT, "application/json, text/event-stream");
        if let Some((name, value)) = &self.authorization {
            builder = builder.header(name.clone(), value.clone());
        }
        if let Some(session) = session {
            builder = builder.header("mcp-protocol-version", &session.version);
            if let Some(id) = &session.id {
                builder = builder.header("mcp-session-id", id.clone());
            }
        }
        builder
    }
}

async fn read_reply(
    response: reqwest::Response,
    id: Option<&Value>,
) -> Result<Option<JsonRpcResponse>> {
    let response = response.error_for_status()?;
    let Some(id) = id else {
        return Ok(None);
    };
    let expected = id_key(id).context("invalid upstream request id")?;
    let sse = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    if !sse {
        let reply: JsonRpcResponse = serde_json::from_slice(
            &mcp_broker_common::route::response::collect_http(response, MAX_REPLY).await?,
        )?;
        ensure!(
            reply.jsonrpc == "2.0" && id_key(&reply.id).as_deref() == Some(&expected),
            "upstream response id mismatch"
        );
        return Ok(Some(reply));
    }
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut event = Vec::new();
    let mut total = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        total += chunk.len();
        ensure!(
            total <= MAX_REPLY,
            "upstream MCP stream exceeds its size limit"
        );
        buffer.extend_from_slice(&chunk);
        let mut consumed = 0;
        while let Some(size) = buffer[consumed..].iter().position(|&byte| byte == b'\n') {
            let line = &buffer[consumed..consumed + size];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            consumed += size + 1;
            if line.is_empty() {
                if let Ok(reply) = serde_json::from_slice::<JsonRpcResponse>(&event) {
                    if reply.jsonrpc == "2.0" && id_key(&reply.id).as_deref() == Some(&expected) {
                        return Ok(Some(reply));
                    }
                }
                event.clear();
            } else if let Some(data) = line.strip_prefix(b"data:") {
                if !event.is_empty() {
                    event.push(b'\n');
                }
                event.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            }
        }
        buffer.drain(..consumed);
    }
    anyhow::bail!("upstream MCP stream ended before its response")
}
