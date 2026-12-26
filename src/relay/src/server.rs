use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use anyhow::Result;
use axum::{
    body::to_bytes,
    extract::Request,
    http::{header, Method, StatusCode},
    response::{IntoResponse, Response},
    Json, Router,
};
use mcpbroker_common::{
    config::{RelayConfig, Secrets, TransportKind},
    model::{rpc::JsonRpcRequest, NamespaceSeparator},
    route::server::serve,
    utils::shutdown::shutdown,
};
use tokio::task::JoinHandle;

use crate::{
    dispatch::Dispatch,
    transport::{self, direct, TransportProvider, Workspace},
};

pub async fn run(
    config: &RelayConfig,
    secrets: &Secrets,
    separator: NamespaceSeparator,
) -> Result<()> {
    if config.transport.kind == TransportKind::Connect {
        return run_connect(config, secrets, separator).await;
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
            match start_worker(factory.as_ref(), workspace, config, secrets, separator).await {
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
) -> Result<JoinHandle<()>> {
    let transport = factory.open(workspace).await?;
    let dispatcher = Dispatch::new(config, workspace, secrets, separator)?;
    let interval = factory.interval();
    Ok(tokio::spawn(async move {
        loop {
            match transport.poll().await {
                Ok(deliveries) => {
                    for delivery in deliveries {
                        let response = dispatcher.handle(&delivery.request).await;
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

async fn run_connect(
    config: &RelayConfig,
    secrets: &Secrets,
    separator: NamespaceSeparator,
) -> Result<()> {
    let listen = config.transport.connect.listen;
    let timeout = config.transport.connect.timeout;
    let workspace = transport::file_queue::connect_workspace()?;
    let dispatcher = Arc::new(Dispatch::new(config, &workspace, secrets, separator)?);
    let router = Router::new()
        .route("/healthz", axum::routing::get(|| async { "ok" }))
        .fallback(move |request: Request| {
            let dispatcher = dispatcher.clone();
            async move { connect_request(dispatcher, request, timeout).await }
        });
    serve(router, listen).await
}

async fn connect_request(
    dispatcher: Arc<Dispatch>,
    request: Request,
    timeout: std::time::Duration,
) -> Response {
    if request.headers().contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.method() == Method::CONNECT {
        let Some(authority) = direct::request_authority(&request) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if !dispatcher.origins.contains(&authority) {
            return (StatusCode::FORBIDDEN, "CONNECT destination is not allowed").into_response();
        }
        return direct::bridge(request, direct::dial_origin(&authority).await).await;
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
    let request = JsonRpcRequest::parse(&body);
    let Ok(reply) = tokio::time::timeout(timeout, dispatcher.handle(&request)).await else {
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
