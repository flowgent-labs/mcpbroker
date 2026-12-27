use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use mcpbroker_common::{
    apm::metrics::Metrics,
    config::{RelayConfig, Secrets},
    model::url,
    storage::RelayHeartbeat,
};
use tokio::task::JoinHandle;

use crate::transport::Transport;

pub struct Monitor(JoinHandle<()>);

impl Drop for Monitor {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn heartbeat(config: &RelayConfig, secrets: &Secrets, role: &str) -> Result<Option<Monitor>> {
    let heartbeat = &config.heartbeat;
    if heartbeat.api_url.is_empty() {
        return Ok(None);
    }
    let mut endpoint = url(&heartbeat.api_url)?;
    let path = format!(
        "{}/api/relay/nodes/heartbeat",
        endpoint.path().trim_end_matches('/')
    );
    endpoint.set_path(&path);
    endpoint.set_query(None);
    let beat = RelayHeartbeat {
        transport: heartbeat.transport.clone(),
        kind: config.transport.kind,
        role: role.into(),
        node_id: heartbeat.node_id.clone(),
        endpoint: heartbeat.advertised_endpoint.clone(),
    };
    let interval = heartbeat.interval;
    let token = secrets.resolve_optional(&heartbeat.secret_ref)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("initialize relay heartbeat")?;
    Ok(Some(Monitor(tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval);
        loop {
            tick.tick().await;
            let mut request = client.post(endpoint.clone()).json(&beat);
            if let Some(secret) = &token {
                request = request.bearer_auth(secret);
            }
            if !request
                .send()
                .await
                .is_ok_and(|reply| reply.status().is_success())
            {
                tracing::debug!("relay heartbeat could not be delivered");
            }
        }
    }))))
}

struct Queue {
    metrics: Arc<Metrics>,
    key: String,
    side: &'static str,
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.metrics.remove_queue(&self.key, self.side);
    }
}

pub(super) fn queue(
    transport: Transport,
    metrics: Arc<Metrics>,
    key: String,
    side: &'static str,
) -> Monitor {
    let scope = Queue { metrics, key, side };
    Monitor(tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tick.tick().await;
            if let Ok(Some(sample)) = transport.sample().await {
                scope.metrics.queue(scope.key.clone(), scope.side, sample);
            }
        }
    }))
}
