use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use anyhow::Result;
use axum::{
    body::to_bytes,
    extract::Request,
    http::{header, Method, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    Json, Router,
};
use mcpbroker_common::{
    apm::{
        metrics::{self, Metrics},
        trace,
    },
    config::{RelayConfig, Secrets, TransportKind},
    model::{
        rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
        NamespaceSeparator,
    },
    route::server::serve,
    utils::shutdown::shutdown,
};
use serde_json::{json, Value};
use tokio::{
    net::TcpStream,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tracing::Instrument as _;
use uuid::Uuid;

use crate::{
    dispatch::Dispatch,
    transport::{self, direct, file_queue::StreamMailbox, TransportProvider, Workspace},
    TCP_OPEN,
};

pub async fn run(
    config: &RelayConfig,
    secrets: &Secrets,
    separator: NamespaceSeparator,
    metrics: Arc<Metrics>,
) -> Result<()> {
    if config.transport.kind == TransportKind::Connect {
        return run_connect(config, secrets, separator, metrics).await;
    }
    let factory = transport::provider(config, secrets)?;
    let mut workers: BTreeMap<PathBuf, JoinHandle<()>> = BTreeMap::new();
    let mut workspaces = factory.servers().await?;
    let mut tick = tokio::time::interval(factory.interval());
    let stop = shutdown();
    tokio::pin!(stop);
    tracing::info!(transport = ?config.transport.kind, "relay server started");
    loop {
        workers.retain(|_, worker| !worker.is_finished());
        let active = workspaces
            .iter()
            .map(|workspace| &workspace.project)
            .collect::<std::collections::BTreeSet<_>>();
        workers.retain(|project, worker| {
            if active.contains(project) {
                true
            } else {
                worker.abort();
                false
            }
        });
        for workspace in &workspaces {
            if workers.contains_key(&workspace.project) {
                continue;
            }
            match start_worker(
                factory.as_ref(),
                workspace,
                config,
                secrets,
                separator,
                metrics.clone(),
            )
            .await
            {
                Ok(worker) => {
                    workers.insert(workspace.project.clone(), worker);
                }
                Err(error) => {
                    tracing::warn!(project = %workspace.project.display(), %error, "could not start relay workspace")
                }
            }
        }
        tokio::select! {
            _ = &mut stop => break,
            _ = tick.tick() => match factory.servers().await {
                Ok(next) => workspaces = next,
                Err(error) => tracing::warn!(%error, "scan relay workspaces"),
            },
        }
    }
    for (_, worker) in workers {
        worker.abort();
        let _ = worker.await;
    }
    Ok(())
}

async fn start_worker(
    factory: &dyn TransportProvider,
    workspace: &Workspace,
    config: &RelayConfig,
    secrets: &Secrets,
    separator: NamespaceSeparator,
    metrics: Arc<Metrics>,
) -> Result<JoinHandle<()>> {
    let transport = factory.open(workspace).await?;
    let dispatcher = Dispatch::new(config, workspace, secrets, separator)?;
    let interval = factory.interval();
    let monitor = crate::monitor::queue(
        transport.clone(),
        metrics.clone(),
        workspace.project.to_string_lossy().into(),
        "requests",
    );
    Ok(tokio::spawn(async move {
        let _monitor = monitor;
        let mut connections = JoinSet::new();
        loop {
            while connections.try_join_next().is_some() {}
            match transport.poll().await {
                Ok(deliveries) => {
                    for mut delivery in deliveries {
                        metrics.relay_request();
                        let span = tracing::info_span!(
                            "relay.server",
                            otel.kind = "consumer",
                            trace_id = tracing::field::Empty,
                            span_id = tracing::field::Empty
                        );
                        if let Ok(request) = &mut delivery.request {
                            trace::parent(&span, &request.take_relay_trace());
                        }
                        let response = async {
                            match &delivery.request {
                                Ok(request) if request.method == TCP_OPEN => {
                                    open_tcp(
                                        request,
                                        transport.streams(),
                                        &dispatcher,
                                        &mut connections,
                                    )
                                    .await
                                }
                                _ => dispatcher.handle(&delivery.request).await,
                            }
                        }
                        .instrument(span)
                        .await;
                        while let Err(error) =
                            transport.complete(&delivery, response.as_ref()).await
                        {
                            tracing::warn!(%error, "commit relay response or offset");
                            tokio::time::sleep(interval).await;
                        }
                    }
                }
                Err(error) => tracing::warn!(%error, "poll relay requests"),
            }
            tokio::time::sleep(interval).await;
        }
    }))
}

async fn open_tcp(
    request: &JsonRpcRequest,
    streams: Option<&StreamMailbox>,
    dispatcher: &Dispatch,
    connections: &mut JoinSet<()>,
) -> Option<JsonRpcResponse> {
    let id = request.id.clone()?;
    let result = async {
        let mailbox = streams.ok_or_else(|| RpcError::new(-32000, "TCP mailbox not configured"))?;
        let target = request.params["backend_ref"].as_str()
            .ok_or_else(|| RpcError::new(-32602, "missing TCP backend name"))?;
        let endpoint = request.params["endpoint"].as_str()
            .ok_or_else(|| RpcError::new(-32602, "missing TCP endpoint"))?;
        let endpoint = dispatcher.tcp_target(target, endpoint)?;
        let session_id = request.params["session"].as_str().and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| RpcError::new(-32602, "invalid TCP session"))?;
        let session = mailbox.claim(session_id).await
            .map_err(|_| RpcError::new(-32000, "TCP session unavailable"))?;
        let socket = timeout(std::time::Duration::from_secs(5), TcpStream::connect((endpoint.0.as_str(), endpoint.1)))
            .await.ok().and_then(Result::ok)
            .ok_or_else(|| RpcError::new(-32000, "TCP destination unavailable"))?;
        tracing::info!(backend_ref = %target, session = %session_id, "FILE relay TCP connection opened");
        connections.spawn(session.transfer(socket));
        Ok::<Value, RpcError>(json!({}))
    }.await;
    Some(JsonRpcResponse::new(id, result))
}

async fn run_connect(
    config: &RelayConfig,
    secrets: &Secrets,
    separator: NamespaceSeparator,
    metrics: Arc<Metrics>,
) -> Result<()> {
    let listen = config.transport.connect.listen;
    let timeout = config.transport.connect.timeout;
    let workspace = transport::file_queue::connect_workspace()?;
    let dispatcher = Arc::new(Dispatch::new(config, &workspace, secrets, separator)?);
    let counts = metrics.clone();
    let router = Router::new()
        .route("/healthz", axum::routing::get(|| async { "ok" }))
        .fallback(move |request: Request| {
            let dispatcher = dispatcher.clone();
            let counts = counts.clone();
            async move { connect_request(dispatcher, request, timeout, counts).await }
        })
        .layer(middleware::from_fn_with_state(metrics, metrics::record));
    if let Some(acceptor) = config.transport.connect.acceptor.clone() {
        let listener = tokio::net::TcpListener::bind(listen).await?;
        mcpbroker_common::route::server::serve_http(
            listener,
            router,
            &mcpbroker_common::config::HttpRoleConfig::default(),
            Some(acceptor),
        )
        .await
    } else {
        serve(router, listen).await
    }
}

#[tracing::instrument(skip_all, name = "relay.server")]
async fn connect_request(
    dispatcher: Arc<Dispatch>,
    request: Request,
    timeout: std::time::Duration,
    metrics: Arc<Metrics>,
) -> Response {
    metrics.relay_request();
    if request.headers().contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.method() == Method::CONNECT {
        let Some(authority) = direct::request_authority(&request) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let database = dispatcher.database_origins.get(&authority);
        if !dispatcher.allow_dynamic
            && database.is_none()
            && !dispatcher.origins.contains(&authority)
        {
            return (StatusCode::FORBIDDEN, "CONNECT destination is not allowed").into_response();
        }
        let stream = direct::dial_origin(&authority).await;
        if let Some(backend) = database.filter(|_| stream.is_ok()) {
            tracing::info!(backend_ref = %backend, %authority, "CONNECT relay TCP connection opened");
        }
        return direct::bridge(request, stream, direct::Framing::FromPeer).await;
    }
    if request.uri().scheme().is_some() {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.method() == Method::DELETE && request.headers().contains_key("mcp-session-id") {
        return StatusCode::NO_CONTENT.into_response();
    }
    if request.method() != Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let sse = request
        .headers()
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.contains("text/event-stream") && !value.contains("application/json")
        });
    let Ok(body) = to_bytes(request.into_body(), 4 * 1024 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let mut request = JsonRpcRequest::parse(&body);
    if let Ok(request) = &mut request {
        request.take_relay_trace();
    }
    let Ok(reply) = tokio::time::timeout(timeout, dispatcher.handle(&request)).await else {
        metrics.relay_timeout();
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    };
    match reply {
        Some(response) if sse => (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!(
                "data: {}\n\n",
                serde_json::to_string(&response).expect("RPC response serializes")
            ),
        )
            .into_response(),
        Some(response) => Json(response).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}
