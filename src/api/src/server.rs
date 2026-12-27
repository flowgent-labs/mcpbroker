use std::sync::Arc;

use anyhow::{ensure, Result};
use mcpbroker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::Authenticator,
    cache::Cache,
    config::Config,
    route::{server::serve_http, tls},
    storage::{import_manifests, VirtualServerStore},
};
use tokio::net::TcpListener;

use crate::{handler::ControlPlane, router};

pub async fn run(config: Config) -> Result<()> {
    let store = VirtualServerStore::connect(&config.storage, &config.secrets).await?;
    if config.broker.import_manifests_on_start {
        import_manifests(
            &store,
            &config.broker.manifests_dir,
            config.broker.protocol.namespace_separator,
        )
        .await?;
    }
    store.refresh_catalog().await?;
    let relay = &config.relayer;
    let transport = match relay.transport.kind {
        mcpbroker_common::config::TransportKind::File => {
            serde_json::to_value(&relay.transport.file)?
        }
        mcpbroker_common::config::TransportKind::Connect => {
            serde_json::to_value(&relay.transport.connect)?
        }
    };
    store
        .relay_transport(
            &relay.heartbeat.transport,
            relay.transport.kind,
            Some(transport),
        )
        .await?;
    let limit = config.server.api.max_in_flight_requests;
    ensure!(
        limit > 0 && limit <= tokio::sync::Semaphore::MAX_PERMITS,
        "invalid server.api.max_in_flight_requests"
    );
    let transport = tls::acceptor(&config.server.tls, &config.secrets)?;
    let cache = Cache::connect(&config.cache, &config.secrets).await?;
    let state = ControlPlane::new(config, store.clone());
    let auth = Authenticator::new(state.config.broker.auth.oidc.clone(), cache)?;
    let metrics = Arc::new(Metrics::default());
    let listener = TcpListener::bind(state.config.server.api.bind).await?;
    let _management = metrics::start(&state.config.mgmt, metrics.clone(), Some(store)).await?;
    let router = router::routes(state.clone(), auth, metrics)?;
    tracing::info!(listen = %listener.local_addr()?, "control plane listening");
    let recovering = state.clone();
    let reconciliation = tokio::spawn(async move {
        if let Err(error) = recovering.recover().await {
            tracing::error!(%error, "workload recovery failed");
        }
        if let Err(error) = recovering.reconcile_resources(true).await {
            tracing::error!(%error, "declarative resource recovery failed");
        }
        if let Err(error) = recovering.reconcile_workloads().await {
            tracing::warn!(%error,"initial workload inspection failed");
        }
        let observers = recovering.clone();
        let observability = tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                tick.tick().await;
                if let Err(error) = observers.reconcile_observability().await {
                    tracing::debug!(%error, "observability reconciliation unavailable");
                }
            }
        });
        let _abort_observability = tokio_util::task::AbortOnDropHandle::new(observability);
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            if let Err(error) = recovering.reconcile_resources(false).await {
                tracing::warn!(%error, "declarative resource reconciliation failed");
            }
            if let Err(error) = recovering.reconcile_workloads().await {
                tracing::warn!(%error,"workload status reconciliation failed");
            }
        }
    });
    let result = serve_http(listener, router, &state.config.server.api, transport).await;
    reconciliation.abort();
    result
}
