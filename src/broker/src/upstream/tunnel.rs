use std::time::Duration;

use anyhow::Result;
use mcpbroker_common::model::{url, Backend, BackendTls, RelayTunnel};
use mcpbroker_relay::ConnectProxy;
use reqwest::{header, Client, Proxy, Url};
use tokio::sync::OnceCell;

use super::Credentials;

pub(crate) struct Tunnel {
    relay: RelayTunnel,
    destination: Url,
    destination_tls: Option<BackendTls>,
    secrets: mcpbroker_common::config::Secrets,
    proxy_auth: Credentials,
    auth_client: Client,
    proxy: OnceCell<ConnectProxy>,
    unauthenticated: Option<OnceCell<Client>>,
}

impl Tunnel {
    pub(crate) fn new(
        relay: &Backend,
        destination: &Backend,
        secrets: &mcpbroker_common::config::Secrets,
    ) -> Result<Self> {
        let auth = relay.http_auth().cloned().unwrap_or_default();
        Ok(Self {
            relay: relay.relay_tunnel()?.clone(),
            destination: url(&destination.endpoint)?,
            destination_tls: destination.tls.clone(),
            secrets: secrets.clone(),
            unauthenticated: (!auth.configured()).then(OnceCell::new),
            proxy_auth: Credentials::with_secrets(auth, secrets),
            auth_client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .build()?,
            proxy: OnceCell::new(),
        })
    }

    pub(crate) async fn client(&self) -> Result<Client> {
        let proxy = self
            .proxy
            .get_or_try_init(|| {
                ConnectProxy::start(
                    &self.relay,
                    &self.destination,
                    Duration::from_secs(10),
                    &self.secrets,
                )
            })
            .await?;
        let endpoint = format!("http://{}", proxy.address());
        if let Some(cell) = &self.unauthenticated {
            return Ok(cell
                .get_or_try_init(|| async {
                    self.client_with_headers(&endpoint, header::HeaderMap::new())
                })
                .await?
                .clone());
        }
        let mut headers = self.proxy_auth.headers(&self.auth_client).await?;
        if let Some(authorization) = headers.remove(header::AUTHORIZATION) {
            headers.insert(header::PROXY_AUTHORIZATION, authorization);
        }
        self.client_with_headers(&endpoint, headers)
    }

    fn client_with_headers(&self, endpoint: &str, headers: header::HeaderMap) -> Result<Client> {
        let builder = Client::builder()
            .no_proxy()
            .https_only(true)
            .tls_built_in_native_certs(true)
            .proxy(Proxy::https(endpoint)?.headers(headers))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        Ok(match &self.destination_tls {
            Some(tls) => tls.configure_with_secrets(builder, &self.secrets)?,
            None => builder,
        }
        .build()?)
    }
}
