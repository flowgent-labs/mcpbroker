use std::time::Duration;

use anyhow::{ensure, Result};
use mcpbroker_common::model::{url, Backend, BackendTls};
use reqwest::{header, Client, Proxy};

use super::Credentials;

pub(crate) struct Tunnel {
    endpoint: String,
    tls: Option<BackendTls>,
    proxy_auth: Credentials,
    auth_client: Client,
    unauthenticated: Option<Client>,
}

impl Tunnel {
    pub(crate) fn new(relay: &Backend, target_tls: Option<&BackendTls>) -> Result<Self> {
        let auth = relay.http_auth().cloned().unwrap_or_default();
        let proxy_tls = relay.tls.as_ref();
        if url(&relay.endpoint)?.scheme() == "https" {
            ensure!(
                !proxy_tls.is_some_and(BackendTls::customized)
                    && !target_tls.is_some_and(BackendTls::customized),
                "HTTPS CONNECT requires system TLS trust on both hops; use an HTTP CONNECT listener for custom target TLS"
            );
        }
        let auth_builder = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10));
        let auth_client = match proxy_tls {
            Some(tls) => tls.configure(auth_builder)?,
            None => auth_builder,
        }
        .build()?;
        let unauthenticated = (!auth.configured())
            .then(|| client(&relay.endpoint, target_tls, header::HeaderMap::new()))
            .transpose()?;
        Ok(Self {
            endpoint: relay.endpoint.clone(),
            tls: target_tls.cloned(),
            proxy_auth: Credentials::new(auth),
            auth_client,
            unauthenticated,
        })
    }

    pub(crate) async fn client(&self) -> Result<Client> {
        if let Some(client) = &self.unauthenticated {
            return Ok(client.clone());
        }
        let mut headers = self.proxy_auth.headers(&self.auth_client).await?;
        if let Some(authorization) = headers.remove(header::AUTHORIZATION) {
            headers.insert(header::PROXY_AUTHORIZATION, authorization);
        }
        client(&self.endpoint, self.tls.as_ref(), headers)
    }
}

fn client(endpoint: &str, tls: Option<&BackendTls>, headers: header::HeaderMap) -> Result<Client> {
    let builder = Client::builder()
        .no_proxy()
        .https_only(true)
        .tls_built_in_native_certs(true)
        .proxy(Proxy::https(endpoint)?.headers(headers))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    Ok(match tls {
        Some(tls) => tls.configure(builder)?,
        None => builder,
    }
    .build()?)
}
