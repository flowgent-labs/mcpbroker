use anyhow::{ensure, Context, Result};
use futures::StreamExt;
use reqwest::{
    header::{self, HeaderMap},
    Method, Response, Url,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::model::rpc::{id_key, JsonRpcRequest, JsonRpcResponse};

pub const LATEST_PROTOCOL: &str = "2025-11-25";
pub const SUPPORTED_PROTOCOLS: &[&str] =
    &[LATEST_PROTOCOL, "2025-06-18", "2025-03-26", "2024-11-05"];

pub struct Session {
    pub id: Option<header::HeaderValue>,
    pub version: String,
}

pub struct StreamableHttp<'a> {
    pub client: &'a reqwest::Client,
    pub endpoint: &'a Url,
    pub headers: HeaderMap,
    pub max_bytes: usize,
    pub timeout: Option<std::time::Duration>,
}

impl StreamableHttp<'_> {
    pub async fn initialize(&self, client_name: &str) -> Result<Session> {
        let id = json!(Uuid::new_v4());
        let message = JsonRpcRequest::new(
            Some(id.clone()),
            "initialize",
            json!({
                "protocolVersion": LATEST_PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name":client_name, "version":env!("CARGO_PKG_VERSION")}
            }),
        );
        let response = self.post(&message, None).await?;
        let mut session = Session {
            id: response.headers().get("mcp-session-id").cloned(),
            version: LATEST_PROTOCOL.into(),
        };
        let negotiation = async {
            let result = read_reply(response, Some(&id), self.max_bytes)
                .await?
                .context("missing initialize response")?;
            let result = successful(result)?;
            session.version = result["protocolVersion"]
                .as_str()
                .filter(|version| SUPPORTED_PROTOCOLS.contains(version))
                .context("unsupported MCP upstream protocol version")?
                .into();
            let initialized = JsonRpcRequest::new(None, "notifications/initialized", Value::Null);
            read_reply(
                self.post(&initialized, Some(&session)).await?,
                None,
                self.max_bytes,
            )
            .await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = negotiation {
            self.close(&session).await;
            return Err(error);
        }
        Ok(session)
    }

    pub async fn post(
        &self,
        message: &JsonRpcRequest,
        session: Option<&Session>,
    ) -> Result<Response> {
        Ok(self
            .request(Method::POST, session)
            .json(message)
            .send()
            .await?)
    }

    pub async fn close(&self, session: &Session) {
        if session.id.is_some() {
            let _ = self
                .request(Method::DELETE, Some(session))
                .timeout(std::time::Duration::from_secs(1))
                .send()
                .await;
        }
    }

    fn request(&self, method: Method, session: Option<&Session>) -> reqwest::RequestBuilder {
        let mut builder = self
            .client
            .request(method, self.endpoint.clone())
            .headers(self.headers.clone())
            .headers(crate::apm::trace::headers())
            .header(header::ACCEPT, "application/json, text/event-stream");
        if let Some(timeout) = self.timeout {
            builder = builder.timeout(timeout);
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

pub fn successful(response: JsonRpcResponse) -> Result<Value> {
    response
        .into_result()
        .map_err(|error| anyhow::anyhow!("upstream JSON-RPC error {}", error.code))
}

pub async fn read_reply(
    response: reqwest::Response,
    id: Option<&Value>,
    max_bytes: usize,
) -> Result<Option<JsonRpcResponse>> {
    let status = response.status();
    ensure!(
        status.is_success(),
        "upstream returned HTTP {}",
        status.as_u16()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|length| length <= max_bytes as u64),
        "upstream response exceeds {max_bytes} bytes"
    );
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
        let reply: JsonRpcResponse =
            serde_json::from_slice(&super::response::collect_http(response, max_bytes).await?)?;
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
            total <= max_bytes,
            "upstream response exceeds {max_bytes} bytes"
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
