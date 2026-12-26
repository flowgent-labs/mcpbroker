mod api;
mod reconcile;
mod status;

use std::{sync::Arc, time::Duration};

use anyhow::{ensure, Result};
use futures::StreamExt;
use kube::{
    api::{ApiResource, DynamicObject, GroupVersionKind},
    runtime::{controller::Controller, watcher},
    Api, Client,
};
use mcpbroker_common::{
    config::{ControllerConfig, Secrets},
    model::{validate_name, GROUP, KIND, PLURAL, VERSION},
    utils::shutdown::shutdown,
};

pub async fn run(config: &ControllerConfig, secrets: &Secrets) -> Result<()> {
    validate_name(&config.namespace)?;
    ensure!(
        config.reconcile_interval_seconds > 0,
        "controller reconciliation interval must be positive"
    );
    let broker = api::BrokerApi::new(config, secrets)?;
    let resource =
        ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk(GROUP, VERSION, KIND), PLURAL);
    let api: Api<DynamicObject> =
        Api::namespaced_with(Client::try_default().await?, &config.namespace, &resource);
    let context = Arc::new(reconcile::Context {
        api: api.clone(),
        broker,
        interval: Duration::from_secs(config.reconcile_interval_seconds),
    });

    tracing::info!(
        namespace = config.namespace,
        "watching VirtualMCPServer resources"
    );
    let reconciliations = Controller::new_with(api, watcher::Config::default(), resource)
        .graceful_shutdown_on(shutdown())
        .run(reconcile::reconcile, reconcile::retry, context);
    tokio::pin!(reconciliations);
    while let Some(result) = reconciliations.next().await {
        if let Err(error) = result {
            tracing::warn!(%error, "VirtualMCPServer reconciliation failed");
        }
    }
    Ok(())
}
