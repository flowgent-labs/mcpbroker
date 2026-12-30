use std::{io::Cursor, net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    auth::upstream::Credentials,
    config::Secrets,
    model::{
        database::{ConnectionSettings, DatabaseDialect},
        url, Backend, BackendTls,
    },
};
use mcpbroker_relay::{ConnectTunnel, TCP_TARGET_HEADER, TCP_UPGRADE};
use reqwest::{header, StatusCode, Url};
use rustls::pki_types::ServerName;
use tokio::{
    io::{self, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::OnceCell,
    task::{JoinHandle, JoinSet},
};
use tokio_rustls::TlsConnector;

pub(super) struct DatabaseRelay {
    route: Arc<Route>,
    local: OnceCell<Listener>,
    capacity: usize,
}

struct Listener {
    address: SocketAddr,
    task: JoinHandle<()>,
}

enum RelayHop {
    File {
        bridge: Url,
        target: String,
    },
    Connect {
        tunnel: ConnectTunnel,
        authority: String,
    },
}

trait DatabaseWire: io::AsyncRead + io::AsyncWrite + Unpin + Send {}
impl<T: io::AsyncRead + io::AsyncWrite + Unpin + Send> DatabaseWire for T {}

struct Route {
    hop: RelayHop,
    client: reqwest::Client,
    auth: Credentials,
    tls: Option<(TlsConnector, ServerName<'static>)>,
    postgres: bool,
    connect_timeout: Duration,
}

impl DatabaseRelay {
    pub(super) fn new(
        backend: &Backend,
        dialect: DatabaseDialect,
        settings: &ConnectionSettings,
        peer: &Backend,
        secrets: &Secrets,
    ) -> Result<Self> {
        let upstream = peer.relay_upstream()?;
        let tunnel = peer.relay_tunnel()?;
        let client = reqwest::Client::builder()
            .http1_only()
            .no_proxy()
            .connect_timeout(settings.connect_timeout)
            .redirect(reqwest::redirect::Policy::none());
        let secure = dialect.tls_enabled(&settings.endpoint, backend.tls.as_ref());
        let port = settings.endpoint.port().unwrap_or(match dialect {
            DatabaseDialect::Postgres => 5432,
            DatabaseDialect::Mongo => 27017,
            DatabaseDialect::ClickHouse if secure => 9440,
            DatabaseDialect::ClickHouse => 9000,
            DatabaseDialect::BigQuery => anyhow::bail!("BigQuery is not a native TCP backend"),
        });
        let host = settings
            .endpoint
            .host_str()
            .context("database endpoint host is missing")?;
        let tls = secure
            .then(|| database_tls(backend.tls.as_ref(), host.trim_matches(['[', ']']), secrets))
            .transpose()?;
        let authority = format!("{host}:{port}");
        let (hop, client) = if peer.uses_connect() {
            (
                RelayHop::Connect {
                    tunnel: ConnectTunnel::new(tunnel, settings.connect_timeout, secrets)?,
                    authority,
                },
                client.build()?,
            )
        } else {
            let mut bridge = url(&upstream.endpoint)?;
            let path = format!(
                "{}/tcp/{}",
                bridge.path().trim_end_matches('/'),
                backend.name
            );
            bridge.set_path(&path);
            (
                RelayHop::File {
                    bridge,
                    target: format!("tcp://{authority}"),
                },
                tunnel.file_client(client, secrets)?.build()?,
            )
        };
        Ok(Self {
            route: Arc::new(Route {
                hop,
                client,
                auth: Credentials::with_secrets(upstream.auth, secrets),
                tls,
                postgres: dialect == DatabaseDialect::Postgres,
                connect_timeout: settings.connect_timeout,
            }),
            local: OnceCell::new(),
            // The MongoDB driver's monitor uses connections outside its query pool.
            capacity: (settings.max_connections as usize).saturating_add(2),
        })
    }

    pub(super) async fn local(&self) -> Result<SocketAddr> {
        let listener = self
            .local
            .get_or_try_init(|| async {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
                let address = listener.local_addr()?;
                let route = self.route.clone();
                let capacity = self.capacity;
                let task = tokio::spawn(async move {
                    let mut connections = JoinSet::new();
                    loop {
                        tokio::select! {
                            incoming = listener.accept(), if connections.len() < capacity => {
                                let Ok((socket, _)) = incoming else { break };
                                let route = route.clone();
                                connections.spawn(async move {
                                    if let Err(error) = route.forward(socket).await {
                                        tracing::debug!(%error, "database relay connection ended");
                                    }
                                });
                            }
                            _ = connections.join_next(), if !connections.is_empty() => {}
                        }
                    }
                });
                Ok::<_, anyhow::Error>(Listener { address, task })
            })
            .await?;
        Ok(listener.address)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Route {
    async fn forward(&self, mut local: TcpStream) -> Result<()> {
        let mut headers = self.auth.headers(&self.client).await?;
        let mut wire: Box<dyn DatabaseWire> = match &self.hop {
            RelayHop::Connect { tunnel, authority } => {
                let authorization = headers.remove(header::AUTHORIZATION);
                ensure!(
                    headers.is_empty(),
                    "database CONNECT auth requires the Authorization header"
                );
                Box::new(tunnel.open(authority, authorization).await?)
            }
            RelayHop::File { bridge, target } => {
                let upgrade = async {
                    let response = self
                        .client
                        .post(bridge.clone())
                        .headers(headers)
                        .header(header::CONNECTION, "upgrade")
                        .header(header::UPGRADE, TCP_UPGRADE)
                        .header(TCP_TARGET_HEADER, target)
                        .send()
                        .await?;
                    ensure!(
                        response.status() == StatusCode::SWITCHING_PROTOCOLS
                            && response
                                .headers()
                                .get(header::UPGRADE)
                                .is_some_and(|value| value == TCP_UPGRADE),
                        "database FILE relay rejected the connection"
                    );
                    Ok::<_, anyhow::Error>(response.upgrade().await?)
                };
                Box::new(tokio::time::timeout(self.connect_timeout, upgrade).await??)
            }
        };
        if let Some((tls, name)) = &self.tls {
            let handshake = async {
                if self.postgres {
                    // PostgreSQL negotiates TLS with an SSLRequest before its startup message.
                    wire.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await?;
                    ensure!(wire.read_u8().await? == b'S', "PostgreSQL refused TLS");
                }
                Ok::<_, anyhow::Error>(tls.connect(name.clone(), wire).await?)
            };
            let mut wire = tokio::time::timeout(self.connect_timeout, handshake).await??;
            io::copy_bidirectional(&mut local, &mut wire).await?;
        } else {
            io::copy_bidirectional(&mut local, &mut wire).await?;
        }
        Ok(())
    }
}

fn database_tls(
    tls: Option<&BackendTls>,
    host: &str,
    secrets: &Secrets,
) -> Result<(TlsConnector, ServerName<'static>)> {
    let mut roots = rustls::RootCertStore::empty();
    if let Some(ca) = tls.map(|tls| &tls.ca_cert).filter(|ca| !ca.is_empty()) {
        for certificate in rustls_pemfile::certs(&mut Cursor::new(ca.as_bytes())) {
            roots.add(certificate?)?;
        }
    } else {
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    }
    ensure!(
        !roots.is_empty(),
        "database TLS trust store has no certificates"
    );
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots);
    let config = if let Some(tls) = tls.filter(|tls| !tls.client_cert.is_empty()) {
        let certificates = rustls_pemfile::certs(&mut Cursor::new(tls.client_cert.as_bytes()))
            .collect::<std::io::Result<Vec<_>>>()?;
        let key =
            rustls_pemfile::private_key(&mut Cursor::new(tls.client_key_pem(secrets)?.as_bytes()))?
                .context("database TLS private key is missing")?;
        builder.with_client_auth_cert(certificates, key)?
    } else {
        builder.with_no_client_auth()
    };
    Ok((
        TlsConnector::from(Arc::new(config)),
        ServerName::try_from(host.to_owned())?,
    ))
}
