use std::sync::Arc;

use anyhow::{ensure, Result};
use mcp_broker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::Authenticator,
    cache::Cache,
    config::{Config, ServerMode},
    route::{server::serve_http, tls},
    storage::{import_manifests, VirtualServerStore},
};
use tokio::net::TcpListener;

use crate::{handler::ControlPlane, router};

pub async fn run(config: Config) -> Result<()> {
    let store = VirtualServerStore::connect(&config.storage, &config.secret).await?;
    if config
        .broker
        .settings
        .import_manifests_on_start
        .unwrap_or(config.broker.settings.mode == ServerMode::Local)
    {
        import_manifests(&store, &config.broker.settings.manifests_dir).await?;
    }
    let limit = config.server.api.max_in_flight_requests;
    ensure!(
        limit > 0 && limit <= tokio::sync::Semaphore::MAX_PERMITS,
        "invalid server.api.max_in_flight_requests"
    );
    let transport = tls::acceptor(&config.server.tls, &config.secret)?;
    let cache = Cache::connect(&config.cache, &config.secret).await?;
    let state = ControlPlane::new(config, store.clone());
    let auth = Authenticator::new(state.config.broker.auth.oidc.clone(), cache)?;
    let metrics = Arc::new(Metrics::default());
    let listener = TcpListener::bind(state.config.server.api.bind).await?;
    let _management = metrics::start(&state.config.mgmt, metrics.clone(), Some(store)).await?;
    let router = router::routes(state.clone(), auth, metrics);
    tracing::info!(listen = %listener.local_addr()?, "control plane listening");
    let recovering = state.clone();
    let reconciliation = tokio::spawn(async move {
        if let Err(error) = recovering.recover().await {
            tracing::error!(%error, "workload recovery failed");
        }
        if let Err(error) = recovering.reconcile_resources(true).await {
            tracing::error!(%error, "declarative resource recovery failed");
        }
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            if let Err(error) = recovering.reconcile_resources(false).await {
                tracing::warn!(%error, "declarative resource reconciliation failed");
            }
        }
    });
    let result = serve_http(
        listener,
        router,
        &state.config.server.api,
        state.config.broker.settings.idle_timeout_seconds,
        transport,
    )
    .await;
    reconciliation.abort();
    result
}
