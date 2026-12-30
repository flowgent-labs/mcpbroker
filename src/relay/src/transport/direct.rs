use std::{fs::File, io::BufReader, net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::{header, uri::Authority, Method, StatusCode},
    response::{IntoResponse, Response},
};
use hyper_util::rt::TokioIo;
use mcpbroker_common::model::{url, RelayTunnel, TunnelTls, TunnelTlsMode};
use reqwest::Url;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use tokio_rustls::{
    rustls::{self, pki_types::ServerName},
    TlsConnector,
};
use tracing::Instrument as _;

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

#[derive(Clone, Copy)]
pub(crate) enum Framing {
    Raw,
    ToPeer,
    FromPeer,
}

pub(crate) async fn bridge(
    mut request: Request,
    result: Result<Stream>,
    framing: Framing,
) -> Response {
    let Ok(mut downstream) = result else {
        return (StatusCode::BAD_GATEWAY, "CONNECT upstream unavailable").into_response();
    };
    let authority = request_authority(&request);
    let upgrade = hyper::upgrade::on(&mut request);
    let span = tracing::debug_span!(
        "relay.connect",
        authority = authority.as_deref().unwrap_or_default()
    );
    tokio::spawn(
        async move {
            if let Ok(stream) = upgrade.await {
                let mut inbound = TokioIo::new(stream);
                let result = match framing {
                    Framing::Raw => tokio::io::copy_bidirectional(&mut inbound, &mut downstream)
                        .await
                        .map(|_| ())
                        .map_err(anyhow::Error::from),
                    Framing::ToPeer => super::frame::copy_tcp(inbound, downstream)
                        .await
                        .map(|_| ()),
                    Framing::FromPeer => super::frame::copy_tcp(downstream, inbound).await.map(
                        |(response_bytes, request_bytes)| {
                            tracing::debug!(
                                ?authority,
                                request_bytes,
                                response_bytes,
                                "CONNECT relay TCP bytes transferred"
                            );
                        },
                    ),
                };
                if let Err(error) = result {
                    tracing::debug!(%error, "CONNECT relay stream closed");
                }
            }
        }
        .instrument(span),
    );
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
        Self::with_connector(peer, tls, timeout)
    }

    fn with_connector(peer: Url, tls: Option<TlsConnector>, timeout: Duration) -> Result<Self> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()?;
        Ok(Self { peer, client, tls })
    }

    fn for_tunnel(
        tunnel: &RelayTunnel,
        timeout: Duration,
        secrets: &mcpbroker_common::config::Secrets,
    ) -> Result<Self> {
        tunnel.validate()?;
        let tls = (tunnel.tls.mode != TunnelTlsMode::None)
            .then(|| tls_connector(&tunnel.tls, secrets))
            .transpose()?;
        Self::with_connector(url(tunnel.endpoint())?, tls, timeout)
    }

    pub(crate) async fn handle(&self, request: Request) -> Response {
        if request.headers().contains_key(header::ORIGIN) {
            return StatusCode::FORBIDDEN.into_response();
        }
        if request.method() == Method::CONNECT {
            let Some(authority) = request_authority(&request) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let stream = tokio::time::timeout(DIAL_TIMEOUT, self.connect(&authority, None))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            return bridge(request, stream, Framing::Raw).await;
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

    async fn connect(
        &self,
        authority: &str,
        authorization: Option<header::HeaderValue>,
    ) -> Result<Stream> {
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
        let mut request = hyper::Request::builder()
            .method(Method::CONNECT)
            .uri(authority)
            .header(header::HOST, authority);
        if let Some(value) = authorization {
            request = request.header(header::PROXY_AUTHORIZATION, value);
        }
        let request = request.body(Body::empty())?;
        let response = sender.send_request(request).await?;
        ensure!(
            response.status() == StatusCode::OK,
            "configured relay refused CONNECT"
        );
        Ok(Box::new(TokioIo::new(hyper::upgrade::on(response).await?)))
    }
}

/// Opens a framed relay CONNECT tunnel and exposes a raw bidirectional byte stream.
pub struct ConnectTunnel {
    proxy: DirectProxy,
    timeout: Duration,
}

impl ConnectTunnel {
    pub fn new(
        tunnel: &RelayTunnel,
        timeout: Duration,
        secrets: &mcpbroker_common::config::Secrets,
    ) -> Result<Self> {
        Ok(Self {
            proxy: DirectProxy::for_tunnel(tunnel, timeout, secrets)?,
            timeout,
        })
    }

    pub async fn open(
        &self,
        authority: &str,
        authorization: Option<header::HeaderValue>,
    ) -> Result<tokio::io::DuplexStream> {
        let framed =
            tokio::time::timeout(self.timeout, self.proxy.connect(authority, authorization))
                .await??;
        let (local, raw) = tokio::io::duplex(super::frame::TCP_CHUNK_BYTES);
        tokio::spawn(async move {
            if let Err(error) = super::frame::copy_tcp(raw, framed).await {
                tracing::debug!(%error, "database CONNECT stream closed");
            }
        });
        Ok(local)
    }
}

/// Local HTTP proxy for the Broker's HTTPS client, with framed streams on the relay hop.
pub struct ConnectProxy {
    address: SocketAddr,
    worker: JoinHandle<()>,
}

impl ConnectProxy {
    pub async fn start(
        tunnel: &RelayTunnel,
        destination: &Url,
        timeout: Duration,
        secrets: &mcpbroker_common::config::Secrets,
    ) -> Result<Self> {
        let proxy = DirectProxy::for_tunnel(tunnel, timeout, secrets)?;
        let host = destination
            .host_str()
            .context("CONNECT destination has no host")?;
        let port = destination
            .port_or_known_default()
            .context("CONNECT destination has no port")?;
        let expected = format!("{host}:{port}").to_ascii_lowercase();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let router = axum::Router::new().fallback(move |request: Request| {
            let proxy = proxy.clone();
            let expected = expected.clone();
            async move {
                if request.method() != Method::CONNECT
                    || request_authority(&request).as_deref() != Some(&expected)
                {
                    return StatusCode::FORBIDDEN.into_response();
                }
                let authorization = request.headers().get(header::PROXY_AUTHORIZATION).cloned();
                let stream = tokio::time::timeout(timeout, proxy.connect(&expected, authorization))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                bridge(request, stream, Framing::ToPeer).await
            }
        });
        let worker = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                tracing::warn!(%error, "serve local CONNECT proxy");
            }
        });
        Ok(Self { address, worker })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for ConnectProxy {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

fn tls_connector(
    tls: &TunnelTls,
    secrets: &mcpbroker_common::config::Secrets,
) -> Result<TlsConnector> {
    let mut roots = rustls::RootCertStore::empty();
    let mut ca = BufReader::new(File::open(&tls.ca_cert).context("open tunnel CA certificate")?);
    for cert in rustls_pemfile::certs(&mut ca) {
        roots.add(cert?)?;
    }
    ensure!(!roots.is_empty(), "tunnel CA file contains no certificates");
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots);
    let config = if tls.mode == TunnelTlsMode::Mtls {
        let mut cert =
            BufReader::new(File::open(&tls.client_cert).context("open tunnel client certificate")?);
        let cert = rustls_pemfile::certs(&mut cert).collect::<std::io::Result<Vec<_>>>()?;
        let pem = secrets.resolve(&tls.client_key_env)?;
        let key = rustls_pemfile::private_key(&mut pem.as_bytes())?
            .context("missing tunnel client key")?;
        builder.with_client_auth_cert(cert, key)?
    } else {
        builder.with_no_client_auth()
    };
    Ok(TlsConnector::from(Arc::new(config)))
}
