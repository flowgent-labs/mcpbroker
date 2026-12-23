use std::{sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::{header, uri::Authority, Method, StatusCode},
    response::{IntoResponse, Response},
};
use hyper_util::rt::TokioIo;
use mcp_broker_common::model::url;
use reqwest::Url;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_rustls::{
    rustls::{self, pki_types::ServerName},
    TlsConnector,
};

const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RPC: usize = 4 * 1024 * 1024;

pub(crate) trait TunnelIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> TunnelIo for T {}
pub(crate) type Stream = Box<dyn TunnelIo>;

pub(crate) fn request_authority(request: &Request) -> Option<String> {
    let authority = request.uri().authority().cloned().or_else(|| {
        request
            .headers()
            .get(header::HOST)?
            .to_str()
            .ok()?
            .parse::<Authority>()
            .ok()
    })?;
    if authority.as_str().contains('@') {
        return None;
    }
    let port = authority.port_u16()?;
    (port > 0).then(|| format!("{}:{port}", authority.host().to_ascii_lowercase()))
}

pub(crate) async fn bridge(mut request: Request, result: Result<Stream>) -> Response {
    let Ok(mut downstream) = result else {
        return (StatusCode::BAD_GATEWAY, "CONNECT upstream unavailable").into_response();
    };
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        if let Ok(stream) = upgrade.await {
            let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(stream), &mut downstream).await;
        }
    });
    StatusCode::OK.into_response()
}

pub(crate) async fn dial_origin(authority: &str) -> Result<Stream> {
    let socket = tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(authority)).await??;
    Ok(Box::new(socket))
}

#[derive(Clone)]
pub(crate) struct DirectProxy {
    peer: Url,
    client: reqwest::Client,
    tls: Option<TlsConnector>,
}

impl DirectProxy {
    pub(crate) fn new(peer: &str, timeout: Duration) -> Result<Self> {
        let peer = url(peer)?;
        ensure!(
            peer.query().is_none(),
            "direct relay endpoint cannot contain a query"
        );
        let tls = if peer.scheme() == "https" {
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            Some(TlsConnector::from(Arc::new(
                rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()?
                .with_root_certificates(roots)
                .with_no_client_auth(),
            )))
        } else {
            None
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()?;
        Ok(Self { peer, client, tls })
    }

    pub(crate) async fn handle(&self, request: Request) -> Response {
        if request.headers().contains_key(header::ORIGIN) {
            return StatusCode::FORBIDDEN.into_response();
        }
        if request.method() == Method::CONNECT {
            let Some(authority) = request_authority(&request) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let stream = tokio::time::timeout(DIAL_TIMEOUT, self.connect(&authority))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            return bridge(request, stream).await;
        }
        if request.uri().scheme().is_some() {
            return (StatusCode::FORBIDDEN, "upstream requests require CONNECT").into_response();
        }
        if !matches!(
            *request.method(),
            Method::POST | Method::GET | Method::DELETE
        ) {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        match self.rpc(request).await {
            Ok(response) => response,
            Err(_) => StatusCode::BAD_GATEWAY.into_response(),
        }
    }

    async fn rpc(&self, request: Request) -> Result<Response> {
        let mut peer = self.peer.clone();
        if peer.path() == "/" {
            peer.set_path(request.uri().path());
        }
        let (parts, body) = request.into_parts();
        peer.set_query(parts.uri.query());
        let mut outbound = self.client.request(parts.method, peer);
        for key in [
            "accept",
            "content-type",
            "authorization",
            "mcp-session-id",
            "mcp-protocol-version",
            "last-event-id",
        ] {
            if let Some(value) = parts.headers.get(key) {
                outbound = outbound.header(key, value.clone());
            }
        }
        let body = to_bytes(body, MAX_RPC).await?;
        let response = outbound.body(body).send().await?;
        let mut out = Response::builder().status(response.status());
        for key in ["content-type", "mcp-session-id", "mcp-protocol-version"] {
            if let Some(value) = response.headers().get(key) {
                out = out.header(key, value);
            }
        }
        Ok(out.body(Body::from_stream(response.bytes_stream()))?)
    }

    async fn connect(&self, authority: &str) -> Result<Stream> {
        let host = self
            .peer
            .host_str()
            .context("relay peer has no host")?
            .trim_matches(['[', ']']);
        let socket = TcpStream::connect((
            host,
            self.peer
                .port_or_known_default()
                .context("relay peer has no port")?,
        ))
        .await?;
        let transport: Stream = match &self.tls {
            Some(tls) => Box::new(
                tls.connect(ServerName::try_from(host.to_owned())?, socket)
                    .await?,
            ),
            None => Box::new(socket),
        };
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(transport)).await?;
        tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        });
        let request = hyper::Request::builder()
            .method(Method::CONNECT)
            .uri(authority)
            .header(header::HOST, authority)
            .body(Body::empty())?;
        let response = sender.send_request(request).await?;
        ensure!(
            response.status() == StatusCode::OK,
            "configured relay refused CONNECT"
        );
        Ok(Box::new(TokioIo::new(hyper::upgrade::on(response).await?)))
    }
}
