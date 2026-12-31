mod api;
mod leader;
mod reconcile;
mod status;

use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::Result;
use axum::{http::StatusCode, routing::get, Router};
use futures::{stream::FuturesUnordered, StreamExt};
use kube::{
    api::{ApiResource, DynamicObject, GroupVersionKind},
    runtime::{controller::Controller, watcher},
    Api, Client,
};
use mcpbroker_common::{
    config::{kubernetes_client, ControllerConfig, Secrets},
    model::{GROUP, KIND, PLURAL, VERSION},
    route::server::serve,
    utils::shutdown::shutdown,
};

pub async fn run(config: &ControllerConfig, kube_auth: &Path, secrets: &Secrets) -> Result<()> {
    let client = kubernetes_client(kube_auth).await?;
    let broker = api::BrokerApi::new(config, secrets)?;
    let resource =
        ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk(GROUP, VERSION, KIND), PLURAL);
    let context = Arc::new(reconcile::Context {
        client: client.clone(),
        resource,
        broker,
        interval: config.reconcile.resync_interval,
        retry: config.reconcile.retry_backoff,
        permits: tokio::sync::Semaphore::new(config.reconcile.max_concurrent_reconciles.into()),
    });

    let ready = Arc::new(AtomicBool::new(false));
    let readiness = ready.clone();
    let health = Router::new()
        .route(&config.health.liveness_path, get(|| async { "ok" }))
        .route(
            &config.health.readiness_path,
            get(move || {
                let readiness = readiness.clone();
                async move {
                    if readiness.load(Ordering::Acquire) {
                        StatusCode::OK
                    } else {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                }
            }),
        );
    tokio::select! {
        result = serve(health, config.health.bind) => result,
        result = operator(config, client, context, ready) => result,
        _ = shutdown() => Ok(()),
    }
}

async fn operator(
    config: &ControllerConfig,
    client: Client,
    context: Arc<reconcile::Context>,
    ready: Arc<AtomicBool>,
) -> Result<()> {
    if !config.leader_election.enabled {
        ready.store(true, Ordering::Release);
        watch(config, context).await;
        return Ok(());
    }
    let election = leader::Election::new(client, config)?;
    let tick = config.leader_election.lease_duration / 3;
    loop {
        match tokio::time::timeout(tick, election.renew()).await {
            Ok(Ok(true)) => {
                ready.store(true, Ordering::Release);
                tokio::select! {
                    _ = election.maintain(tick) => (),
                    _ = watch(config, context.clone()) => return Ok(()),
                }
                ready.store(false, Ordering::Release);
            }
            Ok(Ok(false)) => (),
            result => tracing::warn!(?result, "could not acquire controller reconciliation lease"),
        }
        tokio::time::sleep(tick).await;
    }
}

async fn watch(config: &ControllerConfig, context: Arc<reconcile::Context>) {
    let scopes: Vec<_> = if config.watch_namespaces.is_empty() {
        vec![None]
    } else {
        config
            .watch_namespaces
            .iter()
            .map(|ns| Some(ns.as_str()))
            .collect()
    };
    let watches = scopes
        .into_iter()
        .map(|namespace| {
            let context = context.clone();
            async move {
                let resource = &context.resource;
                let api: Api<DynamicObject> = if let Some(namespace) = namespace {
                    Api::namespaced_with(context.client.clone(), namespace, resource)
                } else {
                    Api::all_with(context.client.clone(), resource)
                };
                tracing::info!(?namespace, "watching VirtualMCPServer resources");
                let reconciliations =
                    Controller::new_with(api, watcher::Config::default(), resource.clone())
                        .with_config(
                            kube::runtime::controller::Config::default()
                                .concurrency(config.reconcile.max_concurrent_reconciles),
                        )
                        .run(reconcile::reconcile, reconcile::retry, context);
                tokio::pin!(reconciliations);
                while let Some(result) = reconciliations.next().await {
                    if let Err(error) = result {
                        tracing::warn!(%error, "VirtualMCPServer reconciliation failed");
                    }
                }
            }
        })
        .collect::<FuturesUnordered<_>>();
    watches.for_each(|()| async {}).await;
}
