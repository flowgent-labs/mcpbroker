use std::time::Duration;

use anyhow::Result;
use mcpbroker_common::model::{BackendTls, PoolPolicy};
use tokio::sync::Semaphore;

pub(super) struct Pool {
    pub(super) client: reqwest::Client,
    pub(super) permits: Semaphore,
    pub(super) response_header_timeout: Duration,
}

impl Pool {
    pub(super) fn new(policy: &PoolPolicy, tls: Option<&BackendTls>) -> Result<Self> {
        let option = |time: Duration| (!time.is_zero()).then_some(time);
        let mut client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .pool_idle_timeout(option(policy.idle_conn_timeout))
            .pool_max_idle_per_host(policy.max_idle_conns.min(policy.max_idle_conns_per_host))
            .tcp_keepalive(option(policy.keep_alive));
        if let Some(timeout) = [policy.dial_timeout, policy.tls_handshake_timeout]
            .into_iter()
            .filter_map(option)
            .min()
        {
            client = client.connect_timeout(timeout);
        }
        if let Some(timeout) = option(policy.request_timeout) {
            client = client.timeout(timeout);
        }
        if !policy.force_http2 {
            client = client.http1_only();
        }
        if let Some(tls) = tls {
            client = tls.configure(client)?;
        }
        Ok(Self {
            client: client.build()?,
            permits: Semaphore::new(policy.max_conns_per_host),
            response_header_timeout: policy.response_header_timeout,
        })
    }
}
