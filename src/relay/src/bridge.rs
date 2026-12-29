use std::sync::Arc;

use anyhow::{Context, Result};
use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use hyper_util::rt::TokioIo;
use mcpbroker_common::{
    apm::{
        metrics::{self, Metrics},
        trace,
    },
    config::{FileQueueConfig, RelayConfig, Secrets, TransportKind},
    model::{
        rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
        FilePsk, TunnelTlsMode, DEFAULT_FILE_TUNNEL_ENDPOINT, FILE_TUNNEL_ENDPOINT_HEADER,
        FILE_TUNNEL_MODE_HEADER, FILE_TUNNEL_PSK_HEADER,
    },
    route::server::serve,
};
use tracing::Instrument as _;
use uuid::Uuid;

use crate::transport::{self, direct::DirectProxy, QueueError, Transport};
use crate::{TCP_OPEN, TCP_TARGET_HEADER, TCP_UPGRADE};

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
    let file = &config.transport.file;
    let provider = transport::provider(config, secrets)?;
    let psk = provider.psk_confirmation()?;
    let proxy = provider.proxy().await?;
    if let Some(streams) = proxy.streams() {
        streams.prepare().await?;
    }
    let _queue = crate::monitor::queue(proxy.clone(), metrics.clone(), String::new(), "responses");
    let router = Router::new()
        .route("/", post(proxy_request))
        .route("/mcp", post(proxy_request))
        .route("/tcp/{backend}", post(tcp_request))
        .route("/mcp/tcp/{backend}", post(tcp_request))
        .route("/healthz", get(|| async { "ok" }))
        .with_state((proxy, metrics.clone()))
        .layer(middleware::from_fn_with_state(
            (file.clone(), psk),
            file_tunnel,
        ))
        .layer(middleware::from_fn_with_state(metrics, metrics::record));
    #[cfg(unix)]
    if let Some(path) = &config.transport.file.mbox_vm_path {
        let unix = UnixBridgeListener::bind(path.join(mcpbroker_common::model::FILE_BRIDGE_SOCKET))
            .await?;
        tokio::try_join!(serve(router.clone(), config.bridge.listen), async {
            axum::serve(unix, router).await?;
            Ok::<(), anyhow::Error>(())
        })?;
        return Ok(());
    }
    serve(router, config.bridge.listen).await
}

async fn file_tunnel(
    State((config, psk)): State<(FileQueueConfig, Option<FilePsk>)>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let expected_endpoint = config
        .mbox_vm_path
        .as_deref()
        .and_then(|path| reqwest::Url::from_file_path(path).ok());
    let endpoint = expected_endpoint
        .as_ref()
        .map_or(DEFAULT_FILE_TUNNEL_ENDPOINT, reqwest::Url::as_str);
    if headers.contains_key(FILE_TUNNEL_ENDPOINT_HEADER)
        || headers.contains_key(FILE_TUNNEL_MODE_HEADER)
    {
        let key_matches = match config.mode {
            TunnelTlsMode::Psk => psk.as_ref().is_some_and(|key| {
                headers
                    .get(FILE_TUNNEL_PSK_HEADER)
                    .is_some_and(|value| key.confirms(value))
            }),
            _ => !headers.contains_key(FILE_TUNNEL_PSK_HEADER),
        };
        if headers
            .get(FILE_TUNNEL_ENDPOINT_HEADER)
            .is_some_and(|value| value != endpoint)
            || headers
                .get(FILE_TUNNEL_MODE_HEADER)
                .is_none_or(|value| value != config.mode.as_str())
            || !key_matches
        {
            return (
                StatusCode::BAD_REQUEST,
                "FILE tunnel does not match the Bridge configuration",
            )
                .into_response();
        }
    }
    next.run(request).await
}

#[cfg(unix)]
struct UnixBridgeListener {
    listener: tokio::net::UnixListener,
    path: std::path::PathBuf,
}

#[cfg(unix)]
impl UnixBridgeListener {
    async fn bind(path: std::path::PathBuf) -> Result<Self> {
        use std::{io::ErrorKind, os::unix::fs::FileTypeExt};

        match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => {
                anyhow::ensure!(
                    metadata.file_type().is_socket(),
                    "FILE Bridge socket path is occupied"
                );
                match tokio::net::UnixStream::connect(&path).await {
                    Ok(_) => anyhow::bail!("FILE Bridge socket already has a listener"),
                    Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
                        tokio::fs::remove_file(&path).await?;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let listener = tokio::net::UnixListener::bind(&path).context("bind FILE Bridge socket")?;
        Ok(Self { listener, path })
    }
}

#[cfg(unix)]
impl axum::serve::Listener for UnixBridgeListener {
    type Io = tokio::net::UnixStream;
    type Addr = tokio::net::unix::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.listener.accept().await {
                Ok(connection) => return connection,
                Err(error) => tracing::warn!(%error, "accept FILE Bridge socket"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

#[cfg(unix)]
impl Drop for UnixBridgeListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn tcp_request(
    State((transport, metrics)): State<(Transport, Arc<Metrics>)>,
    Path(backend): Path<String>,
    mut request: Request,
) -> Response {
    use mcpbroker_common::model::validate_backend_name;
    use serde_json::json;

    if request.headers().contains_key(header::ORIGIN)
        || validate_backend_name(&backend).is_err()
        || request
            .headers()
            .get(header::UPGRADE)
            .is_none_or(|value| value != TCP_UPGRADE)
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(streams) = transport.streams() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(endpoint) = request
        .headers()
        .get(TCP_TARGET_HEADER)
        .and_then(|value| value.to_str().ok())
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    metrics.relay_request();
    let id = Uuid::new_v4();
    let Ok(session) = streams.create(id).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let control = JsonRpcRequest::new(
        Some(json!(id)),
        TCP_OPEN,
        json!({"backend_ref": backend, "session": id, "endpoint": endpoint}),
    );
    let Ok(Some(reply)) = transport.send(control).await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if reply.error.is_some() {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        if let Ok(stream) = upgrade.await {
            session.transfer(TokioIo::new(stream)).await;
        }
    });
    (
        StatusCode::SWITCHING_PROTOCOLS,
        [
            (header::CONNECTION, "upgrade"),
            (header::UPGRADE, TCP_UPGRADE),
        ],
    )
        .into_response()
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
