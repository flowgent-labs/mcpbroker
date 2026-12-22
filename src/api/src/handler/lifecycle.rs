use std::sync::Arc;

use anyhow::Result;
use axum::http::StatusCode;
use mcp_broker_common::{
    config::Config,
    model::{DeploymentMode, Manifest},
    storage::{VirtualServerRecord, VirtualServerStore},
};

use crate::deploy::Deployers;

use super::{
    error::{ApiError, ApiResult},
    locks::ResourceLocks,
};

#[derive(Clone)]
pub(crate) struct ControlPlane {
    pub(crate) config: Arc<Config>,
    pub(super) store: VirtualServerStore,
    deployers: Arc<Deployers>,
    locks: Arc<ResourceLocks>,
    pub(crate) requests: Arc<tokio::sync::Semaphore>,
}

impl ControlPlane {
    pub(crate) fn new(config: Config, store: VirtualServerStore) -> Self {
        let limit = config.server.performance.max_in_flight_requests;
        Self {
            config: Arc::new(config),
            store,
            deployers: Deployers::shared(),
            locks: Arc::new(ResourceLocks::default()),
            requests: Arc::new(tokio::sync::Semaphore::new(limit)),
        }
    }

    pub(super) async fn lock(&self, name: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.locks.acquire(name).await
    }

    pub(super) async fn create(&self, manifest: Manifest) -> ApiResult<VirtualServerRecord> {
        let name = manifest.metadata.name.clone();
        let _guard = self.lock(&name).await;
        if self
            .store
            .desired(&name)
            .await
            .map_err(ApiError::internal)?
            .is_some_and(|resource| !resource.is_deleted())
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "server name is reserved by a declarative source".into(),
            ));
        }
        if !self
            .store
            .reserve(&manifest, None)
            .await
            .map_err(ApiError::internal)?
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "a server with this name already exists".into(),
            ));
        }
        self.provision(&manifest).await?;
        self.store
            .get(&name)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::missing)
    }

    pub(super) async fn delete(&self, name: &str) -> ApiResult<()> {
        let _guard = self.lock(name).await;
        let entry = self
            .store
            .get(name)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::missing)?;
        if entry.management_owner.is_some() {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "delete this server through its declarative source".into(),
            ));
        }
        if entry.source != "online" {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "local servers are managed by their manifest directory".into(),
            ));
        }
        if !matches!(entry.status.as_str(), "ready" | "failed" | "delete_failed") {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "server is changing state".into(),
            ));
        }
        if !self
            .store
            .transition(name, &entry.status, "deleting", entry.endpoint.as_deref())
            .await
            .map_err(ApiError::internal)?
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "server is changing state".into(),
            ));
        }
        self.deprovision(&entry.manifest().map_err(ApiError::internal)?)
            .await
    }

    pub(super) async fn provision(&self, manifest: &Manifest) -> ApiResult<()> {
        let name = &manifest.metadata.name;
        let deployer = self.deployers.select(manifest.spec.deployment);
        match deployer.start(manifest, &self.config).await {
            Ok(endpoint) => {
                let changed = self
                    .store
                    .transition(name, "provisioning", "ready", Some(&endpoint))
                    .await
                    .map_err(ApiError::internal)?;
                if !changed {
                    return Err(ApiError::internal(
                        "workload state changed during provisioning",
                    ));
                }
                Ok(())
            }
            Err(error) => {
                self.store
                    .transition(name, "provisioning", "failed", None)
                    .await
                    .map_err(ApiError::internal)?;
                tracing::error!(%name, error = %format!("{error:#}"), "broker provisioning failed");
                Err(ApiError(
                    StatusCode::BAD_GATEWAY,
                    format!("workload {name} provisioning failed"),
                ))
            }
        }
    }

    pub(super) async fn deprovision(&self, manifest: &Manifest) -> ApiResult<()> {
        let name = &manifest.metadata.name;
        match self
            .deployers
            .select(manifest.spec.deployment)
            .stop(name, &self.config)
            .await
        {
            Ok(()) => self.store.remove(name).await.map_err(ApiError::internal),
            Err(error) => {
                self.store
                    .transition(name, "deleting", "delete_failed", None)
                    .await
                    .map_err(ApiError::internal)?;
                tracing::error!(%name, error = %format!("{error:#}"), "broker deletion failed");
                Err(ApiError(
                    StatusCode::BAD_GATEWAY,
                    format!("workload {name} deletion failed"),
                ))
            }
        }
    }

    pub(crate) async fn recover(&self) -> Result<()> {
        for entry in self
            .store
            .list()
            .await?
            .into_iter()
            .filter(|entry| entry.source == "online" && entry.management_owner.is_none())
        {
            let _guard = self.lock(&entry.name).await;
            let Some(entry) = self.store.get(&entry.name).await? else {
                continue;
            };
            if entry.source != "online" || entry.management_owner.is_some() {
                continue;
            }
            let manifest = entry.manifest()?;
            let operation = match entry.status.as_str() {
                "deleting" => self.deprovision(&manifest).await,
                "provisioning" => self.provision(&manifest).await,
                "ready" if manifest.spec.deployment == DeploymentMode::Host => {
                    if !self
                        .store
                        .transition(&entry.name, "ready", "provisioning", None)
                        .await?
                    {
                        continue;
                    }
                    self.provision(&manifest).await
                }
                _ => continue,
            };
            if let Err(error) = operation {
                tracing::warn!(
                    name = entry.name,
                    error = error.1,
                    "workload recovery incomplete"
                );
            }
        }
        Ok(())
    }
}
