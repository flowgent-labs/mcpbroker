use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{ensure, Result};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use mcpbroker_common::{
    apm::metrics::Metrics,
    auth::oidc::Identity,
    config::{BrokerConfig, HttpRoleConfig},
    model::{
        rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
        Manifest,
    },
    route::request::{origin_allowed, read_body},
};
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::{artifact::Artifacts, handler::tools::ToolService, tfs::Tfs};

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub(crate) struct McpState {
    tools: ToolService,
    permits: Semaphore,
    http: HttpRoleConfig,
    allowed_origins: Vec<String>,
    write_timeout_seconds: u64,
    metrics: Arc<Metrics>,
}

impl McpState {
    pub(super) fn response_limit(&self) -> usize {
        self.http.response_max_message_bytes
    }

    pub(crate) fn new(
        manifest: Manifest,
        http: HttpRoleConfig,
        config: &BrokerConfig,
        artifacts: Option<Arc<Artifacts>>,
        tfs: Option<Arc<Tfs>>,
        metrics: Arc<Metrics>,
    ) -> Result<Arc<Self>> {
        ensure!(
            http.max_in_flight_requests > 0
                && http.max_in_flight_requests <= Semaphore::MAX_PERMITS,
            "invalid server.broker.max_in_flight_requests"
        );
        Ok(Arc::new(Self {
            tools: ToolService::new(manifest, &http, config, artifacts, tfs)?,
            permits: Semaphore::new(http.max_in_flight_requests),
            http,
            allowed_origins: config.allowed_origins.clone(),
            write_timeout_seconds: config.settings.write_timeout_seconds,
            metrics,
        }))
    }
}

pub(super) async fn post(State(service): State<Arc<McpState>>, request: Request) -> Response {
    if !origin_allowed(request.headers(), &service.allowed_origins) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request
        .headers()
        .get("mcp-protocol-version")
        .is_some_and(|value| value.to_str().map_or(true, |v| !VERSIONS.contains(&v)))
    {
        return json_rpc(
            StatusCode::BAD_REQUEST,
            Value::Null,
            Err(RpcError::new(-32600, "unsupported MCP protocol version")),
        );
    }
    let Ok(_permit) = service.permits.try_acquire() else {
        return json_rpc(
            StatusCode::TOO_MANY_REQUESTS,
            Value::Null,
            Err(RpcError::new(-32000, "concurrency limit reached")),
        );
    };
    let identity = request
        .extensions()
        .get::<Identity>()
        .cloned()
        .unwrap_or_default();
    let session_id = request.headers().get("mcp-session-id").cloned();
    if session_id.as_ref().is_some_and(|id| {
        id.as_bytes().is_empty()
            || id.as_bytes().len() > 256
            || !id
                .as_bytes()
                .iter()
                .all(|byte| (0x21..=0x7e).contains(byte))
    }) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let bytes = read_body(
        request.into_body(),
        service.http.max_message_bytes,
        service.http.timeout,
    )
    .await;
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(status) => {
            return json_rpc(
                status,
                Value::Null,
                Err(RpcError::new(-32700, "unreadable request body")),
            )
        }
    };
    let request = match JsonRpcRequest::parse(&bytes) {
        Ok(request) => request,
        Err(error) => return json_rpc(StatusCode::BAD_REQUEST, Value::Null, Err(error)),
    };
    let Some(id) = request.id.clone() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let started = (request.method == "tools/call").then(Instant::now);
    let call = dispatch(&service.tools, &request, identity, session_id);
    let seconds = service.write_timeout_seconds;
    let outcome = if seconds > 0 {
        match tokio::time::timeout(Duration::from_secs(seconds), call).await {
            Ok(outcome) => outcome,
            Err(_) => {
                if let Some(started) = started {
                    service.metrics.record_tool_call(started.elapsed(), false);
                }
                return json_rpc(
                    StatusCode::GATEWAY_TIMEOUT,
                    id,
                    Err(RpcError::new(-32000, "MCP request timed out")),
                );
            }
        }
    } else {
        call.await
    };
    if let Some(started) = started {
        let succeeded = outcome
            .as_ref()
            .is_ok_and(|result| result.get("isError").and_then(Value::as_bool) != Some(true));
        service
            .metrics
            .record_tool_call(started.elapsed(), succeeded);
    }
    let initialize = request.method == "initialize" && outcome.is_ok();
    let mut response = json_rpc(StatusCode::OK, id, outcome);
    if initialize {
        let session = uuid::Uuid::now_v7().to_string();
        response.headers_mut().insert(
            "mcp-session-id",
            HeaderValue::from_str(&session).expect("UUID header"),
        );
    }
    response
}

pub(super) async fn get(State(service): State<Arc<McpState>>, headers: HeaderMap) -> StatusCode {
    if origin_allowed(&headers, &service.allowed_origins) {
        StatusCode::METHOD_NOT_ALLOWED
    } else {
        StatusCode::FORBIDDEN
    }
}

async fn dispatch(
    tools: &ToolService,
    request: &JsonRpcRequest,
    identity: Identity,
    session_id: Option<HeaderValue>,
) -> std::result::Result<Value, RpcError> {
    match request.method.as_str() {
        "initialize" => {
            let requested = request.params["protocolVersion"]
                .as_str()
                .unwrap_or_default();
            let version = VERSIONS
                .iter()
                .copied()
                .find(|version| *version == requested)
                .unwrap_or(VERSIONS[0]);
            Ok(
                json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":tools.name(),"version":env!("CARGO_PKG_VERSION")}}),
            )
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools: Vec<_> = tools.exposed().collect();
            Ok(json!({"tools":tools}))
        }
        "tools/call" => tools.call(request, identity, session_id).await,
        _ => Err(RpcError::new(-32601, "method not found")),
    }
}

fn json_rpc(
    status: StatusCode,
    id: Value,
    result: std::result::Result<Value, RpcError>,
) -> Response {
    (status, Json(JsonRpcResponse::new(id, result))).into_response()
}
