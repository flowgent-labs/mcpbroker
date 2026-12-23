use std::{net::SocketAddr, time::Duration};

use anyhow::Result;
use axum::{http::StatusCode, response::IntoResponse, Router};
use hyper::{
    server::conn::http1,
    service::{service_fn, Service},
};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::watch,
};
use tokio_rustls::TlsAcceptor;

use crate::{config::HttpRoleConfig, utils::shutdown::shutdown};

use super::client_address::ClientAddressResolver;

pub async fn serve(app: Router, listen: SocketAddr) -> Result<()> {
    let listener = TcpListener::bind(listen).await?;
    tracing::info!(listen = %listener.local_addr()?, "listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

pub async fn serve_http(
    listener: TcpListener,
    app: Router,
    config: &HttpRoleConfig,
    idle_timeout_seconds: u64,
    tls: Option<TlsAcceptor>,
) -> Result<()> {
    let stop = shutdown();
    tokio::pin!(stop);
    let (stopping, state) = watch::channel(false);
    let tracker = tokio_util::task::TaskTracker::new();
    let clients = ClientAddressResolver::new(&config.trusted_proxies);
    let idle = Duration::from_secs(idle_timeout_seconds);
    let drain = config.shutdown_timeout;
    let handshake_timeout = if config.timeout.is_zero() {
        Duration::from_secs(30)
    } else {
        config.timeout
    };
    loop {
        let (stream, peer) = tokio::select! {
            _ = &mut stop => break,
            accepted = listener.accept() => accepted?,
        };
        let app = app.clone();
        let clients = clients.clone();
        let mut state = state.clone();
        let tls = tls.clone();
        tracker.spawn(async move {
            if let Some(tls) = tls {
                let handshake = tokio::select! {
                    _ = stopping_signal(&mut state) => return,
                    result = tokio::time::timeout(handshake_timeout, tls.accept(stream)) => result,
                };
                match handshake {
                    Ok(Ok(stream)) => {
                        connection(stream, peer, app, clients, state, idle, drain).await
                    }
                    Ok(Err(error)) => tracing::debug!(%error, "TLS connection failed"),
                    Err(_) => tracing::debug!("TLS handshake timed out"),
                }
            } else {
                connection(stream, peer, app, clients, state, idle, drain).await;
            }
        });
    }
    let _ = stopping.send(true);
    tracker.close();
    tracker.wait().await;
    Ok(())
}

async fn connection(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    peer: SocketAddr,
    app: Router,
    clients: ClientAddressResolver,
    mut state: watch::Receiver<bool>,
    idle: Duration,
    drain: Duration,
) {
    let service = service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
        let clients = clients.clone();
        let router = TowerToHyperService::new(app.clone());
        async move {
            let address = match clients.client_ip(peer.ip(), request.headers()).await {
                Ok(address) => address,
                Err(message) => return Ok((StatusCode::BAD_REQUEST, message).into_response()),
            };
            request.extensions_mut().insert(address);
            router.call(request).await
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout((!idle.is_zero()).then_some(idle));
    let connection = builder.serve_connection(TokioIo::new(stream), service);
    tokio::pin!(connection);
    tokio::select! {
        result = &mut connection => {
            if let Err(error) = result { tracing::debug!(%error, "HTTP connection ended"); }
        }
        _ = stopping_signal(&mut state) => {
            connection.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(drain, connection).await;
        }
    }
}

async fn stopping_signal(state: &mut watch::Receiver<bool>) {
    let _ = state.wait_for(|stopping| *stopping).await;
}
