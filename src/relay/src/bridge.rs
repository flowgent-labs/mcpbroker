use std::sync::Arc;

use anyhow::{Context, Result};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{header, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use mcpbroker_common::{
    apm::{
        metrics::{self, Metrics},
        trace,
    },
    config::{RelayConfig, Secrets, TransportKind},
    model::rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
    route::server::serve,
};
use tracing::Instrument as _;

use crate::transport::{self, direct::DirectProxy, QueueError, Transport};

pub async fn run(config: &RelayConfig, secrets: &Secrets, metrics: Arc<Metrics>) -> Result<()> {
    if config.transport.kind == TransportKind::Connect {
        let peer = config
            .transport
            .connect
            .server_endpoint
            .as_deref()
            .context("CONNECT bridge requires relayer.transport.connect.server_endpoint")?;
        let proxy = DirectProxy::new(peer, config.transport.connect.timeout)?;
        let counts = metrics.clone();
        let router = Router::new()
            .route("/healthz", get(|| async { "ok" }))
            .fallback(move |request: Request| {
                let proxy = proxy.clone();
                let counts = counts.clone();
                async move {
                    counts.relay_request();
                    proxy.handle(request).await
                }
                .instrument(tracing::info_span!(
                    "relay.transport",
                    relay.transport = "CONNECT"
                ))
            })
            .layer(middleware::from_fn_with_state(metrics, metrics::record));
        return serve(router, config.bridge.listen).await;
    }
    let proxy = transport::provider(config, secrets)?.proxy().await?;
    let _queue = crate::monitor::queue(proxy.clone(), metrics.clone(), String::new(), "responses");
    let router = Router::new()
        .route("/", post(proxy_request))
        .route("/mcp", post(proxy_request))
        .route("/healthz", get(|| async { "ok" }))
        .with_state((proxy, metrics.clone()))
        .layer(middleware::from_fn_with_state(metrics, metrics::record));
    serve(router, config.bridge.listen).await
}

#[tracing::instrument(skip_all, name="relay.bridge", fields(otel.kind = "producer"))]
async fn proxy_request(
    State((transport, metrics)): State<(Transport, Arc<Metrics>)>,
    request: Request,
) -> Response {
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
    let mut request = match JsonRpcRequest::parse(&bytes) {
        Ok(request) => request,
        Err(error) => return failure(StatusCode::BAD_REQUEST, None, error),
    };
    request.set_relay_trace(&trace::headers());
    metrics.relay_request();
    let id = request.id.clone();
    match transport
        .send(request)
        .instrument(tracing::info_span!(
            "relay.transport",
            relay.transport = "FILE"
        ))
        .await
    {
        Ok(Some(response)) => Json(response).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(error) => {
            let (status, message) = match error.downcast_ref::<QueueError>() {
                Some(QueueError::DuplicateId) => {
                    (StatusCode::CONFLICT, "request id already in use")
                }
                Some(QueueError::Timeout) => {
                    metrics.relay_timeout();
                    (StatusCode::GATEWAY_TIMEOUT, "relay timeout")
                }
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
