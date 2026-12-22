use anyhow::Result;
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use mcp_broker_common::{
    config::RelayConfig,
    model::rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
    route::server::serve,
};

use crate::transport::{self, QueueError, Transport};

pub async fn run(config: &RelayConfig) -> Result<()> {
    let proxy = transport::provider(config)?.proxy().await?;
    let router = Router::new()
        .route("/", post(proxy_request))
        .route("/mcp", post(proxy_request))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(proxy);
    serve(router, config.proxy.listen).await
}

async fn proxy_request(State(transport): State<Transport>, request: Request) -> Response {
    if request.headers().contains_key(header::ORIGIN) {
        return (StatusCode::FORBIDDEN, "browser origin forbidden").into_response();
    }
    let bytes = match to_bytes(request.into_body(), 8 * 1024 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return failure(
                StatusCode::PAYLOAD_TOO_LARGE,
                None,
                RpcError::new(-32700, "unreadable request body"),
            )
        }
    };
    let request = match JsonRpcRequest::parse(&bytes) {
        Ok(request) => request,
        Err(error) => return failure(StatusCode::BAD_REQUEST, None, error),
    };
    let id = request.id.clone();
    match transport.send(request).await {
        Ok(Some(response)) => Json(response).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(error) => {
            let (status, message) = match error.downcast_ref::<QueueError>() {
                Some(QueueError::DuplicateId) => {
                    (StatusCode::CONFLICT, "request id already in use")
                }
                Some(QueueError::Timeout) => (StatusCode::GATEWAY_TIMEOUT, "relay timeout"),
                None => {
                    tracing::warn!(%error, "relay send failed");
                    (StatusCode::SERVICE_UNAVAILABLE, "relay queue unavailable")
                }
            };
            failure(status, id, RpcError::new(-32000, message))
        }
    }
}

fn failure(status: StatusCode, id: Option<serde_json::Value>, error: RpcError) -> Response {
    (
        status,
        Json(JsonRpcResponse::new(id.unwrap_or_default(), Err(error))),
    )
        .into_response()
}
