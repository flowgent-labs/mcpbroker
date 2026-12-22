use std::{collections::BTreeMap, path::PathBuf};

use anyhow::Result;
use mcp_broker_common::{
    config::{RelayConfig, RelayServerConfig},
    model::rpc::{JsonRpcResponse, RpcError},
    utils::shutdown::shutdown,
};
use tokio::task::JoinHandle;

use crate::{
    command::Runner,
    transport::{self, TransportProvider, Workspace},
    upstream::Upstreams,
};

pub async fn run(config: &RelayConfig) -> Result<()> {
    let factory = transport::provider(config)?;
    let mut workers: BTreeMap<PathBuf, JoinHandle<()>> = BTreeMap::new();
    let mut workspaces = factory.servers().await?;
    let mut tick = tokio::time::interval(factory.interval());
    let stop = shutdown();
    tokio::pin!(stop);
    tracing::info!(transport = config.transport.kind, "relay server started");
    loop {
        workers.retain(|_, worker| !worker.is_finished());
        let active = workspaces
            .iter()
            .map(|workspace| &workspace.project)
            .collect::<std::collections::BTreeSet<_>>();
        workers.retain(|project, worker| {
            if active.contains(project) {
                true
            } else {
                worker.abort();
                false
            }
        });
        for workspace in &workspaces {
            if workers.contains_key(&workspace.project) {
                continue;
            }
            match start_worker(factory.as_ref(), workspace, &config.server).await {
                Ok(worker) => {
                    workers.insert(workspace.project.clone(), worker);
                }
                Err(error) => {
                    tracing::warn!(project = %workspace.project.display(), %error, "could not start relay workspace")
                }
            }
        }
        tokio::select! {
            _ = &mut stop => break,
            _ = tick.tick() => match factory.servers().await {
                Ok(next) => workspaces = next,
                Err(error) => tracing::warn!(%error, "scan relay workspaces"),
            },
        }
    }
    for (_, worker) in workers {
        worker.abort();
        let _ = worker.await;
    }
    Ok(())
}

async fn start_worker(
    factory: &dyn TransportProvider,
    workspace: &Workspace,
    config: &RelayServerConfig,
) -> Result<JoinHandle<()>> {
    let transport = factory.open(workspace).await?;
    let runner = Runner::new(
        config.command.clone(),
        workspace.project.clone(),
        workspace.host_artifacts.clone(),
        workspace.vm_artifacts.clone(),
    )?;
    let upstream = Upstreams::new(&config.upstream)?;
    let interval = factory.interval();
    Ok(tokio::spawn(async move {
        loop {
            match transport.poll().await {
                Ok(deliveries) => {
                    for delivery in deliveries {
                        let response = match &delivery.request {
                            Ok(request) => {
                                let result = match request.method.as_str() {
                                    "vtools/cmd/exec" => runner.run(request).await,
                                    "tools/call" => upstream.call(request.clone()).await,
                                    _ => Err(RpcError::new(-32601, "method not found")),
                                };
                                request
                                    .id
                                    .clone()
                                    .map(|id| JsonRpcResponse::new(id, result))
                            }
                            Err(error) => Some(JsonRpcResponse::new(
                                serde_json::Value::Null,
                                Err(error.clone()),
                            )),
                        };
                        while let Err(error) =
                            transport.complete(&delivery, response.as_ref()).await
                        {
                            tracing::warn!(%error, "commit relay response or offset");
                            tokio::time::sleep(interval).await;
                        }
                    }
                }
                Err(error) => tracing::warn!(%error, "poll relay requests"),
            }
            tokio::time::sleep(interval).await;
        }
    }))
}
