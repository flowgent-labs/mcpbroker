use std::sync::Arc;

use anyhow::Result;
use axum::http::StatusCode;
use mcpbroker_common::{
    config::Config,
    model::{DeploymentMode, Manifest},
    storage::{VirtualServerRecord, VirtualServerStore},
};

use crate::deploy::{Deployers, HostPortsExhausted, StartedBroker};

use super::{
    error::{ApiError, ApiResult},
    locks::ResourceLocks,
};

#[derive(Clone)]
pub(crate) struct ControlPlane {
    pub(crate) config: Arc<Config>,
    pub(crate) store: VirtualServerStore,
    pub(super) deployers: Arc<Deployers>,
    locks: Arc<ResourceLocks>,
    pub(crate) requests: Arc<tokio::sync::Semaphore>,
    pub(super) telemetry: Arc<super::telemetry::Telemetry>,
}

impl ControlPlane {
    pub(crate) fn new(config: Config, store: VirtualServerStore) -> Self {
        let limit = config.server.api.max_in_flight_requests;
        let telemetry = super::telemetry::Telemetry::new(
            config.mgmt.observability.clone(),
            config.secrets.clone(),
        );
        Self {
            config: Arc::new(config),
            store,
            deployers: Deployers::shared(),
            locks: Arc::new(ResourceLocks::default()),
            requests: Arc::new(tokio::sync::Semaphore::new(limit)),
            telemetry: Arc::new(telemetry),
        }
    }

    pub(crate) async fn reconcile_observability(&self) -> Result<()> {
        self.store
            .expire_relay_nodes(chrono::Utc::now().timestamp())
            .await?;
        self.telemetry.queue_alert(&self.store).await
    }

    pub(crate) async fn reconcile_workloads(&self) -> Result<()> {
        for entry in self
            .store
            .list()
            .await?
            .into_iter()
            .filter(|entry| entry.status == "ready")
        {
            let _guard = self.lock(&entry.name).await;
            let Some(entry) = self.store.get(&entry.name).await? else {
                continue;
            };
            if entry.status != "ready" {
                continue;
            }
            let manifest = entry.manifest()?;
            let mode = self.config.broker.deploy.mode;
            match tokio::time::timeout(
                std::time::Duration::from_secs(3),
                self.deployers
                    .select(mode)
                    .running(&entry.name, &self.config),
            )
            .await
            {
                Ok(Ok(true)) => {
                    let _ = self
                        .record_workload(&manifest, "running", entry.endpoint.as_deref(), None)
                        .await;
                }
                Ok(Ok(false)) => {
                    if self
                        .store
                        .transition(&entry.name, "ready", "failed", None)
                        .await?
                    {
                        let _ = self
                            .record_workload(&manifest, "failed", None, Some("fail"))
                            .await;
                    }
                }
                _ => tracing::debug!(name = entry.name, "workload inspection unavailable"),
            }
        }
        Ok(())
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
        if !matches!(entry.status.as_str(), "ready" | "failed" | "delete_failed")
            && entry.suspended == 0
        {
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
        self.record_workload(manifest, "provisioning", None, None)
            .await?;
        match self.start_workload(manifest).await {
            Ok(StartedBroker {
                endpoint,
                native_tools,
            }) => {
                let mut resolved = manifest.clone();
                if let Some(tools) = native_tools {
                    resolved.spec.native_tools = tools;
                }
                let changed = self
                    .store
                    .finish_provision(&resolved, &endpoint)
                    .await
                    .map_err(ApiError::internal)?;
                if !changed {
                    return Err(ApiError::internal(
                        "workload state changed during provisioning",
                    ));
                }
                self.record_workload(manifest, "running", Some(&endpoint), Some("deploy"))
                    .await
            }
            Err(error) => {
                self.store
                    .transition(name, "provisioning", "failed", None)
                    .await
                    .map_err(ApiError::internal)?;
                self.record_workload(manifest, "failed", None, Some("fail"))
                    .await?;
                tracing::error!(%name, error = %format!("{error:#}"), "broker provisioning failed");
                if error.is::<HostPortsExhausted>() {
                    return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, error.to_string()));
                }
                Err(ApiError(
                    StatusCode::BAD_GATEWAY,
                    format!("workload {name} provisioning failed"),
                ))
            }
        }
    }

    pub(super) async fn start_workload(&self, manifest: &Manifest) -> Result<StartedBroker> {
        let secret = if let Some(reference) = &manifest.spec.secret_ref {
            Some(crate::deploy::SecretMount {
                path: self.config.broker.secret_path(reference)?,
                contents: self
                    .store
                    .secret_env(reference, &self.config.broker.master_key)
                    .await?,
            })
        } else {
            None
        };
        self.deployers
            .select(self.config.broker.deploy.mode)
            .start(manifest, &self.config, secret.as_ref())
            .await
    }

    pub(super) async fn deprovision(&self, manifest: &Manifest) -> ApiResult<()> {
        let name = &manifest.metadata.name;
        match self
            .deployers
            .select(self.config.broker.deploy.mode)
            .stop(name, &self.config)
            .await
        {
            Ok(()) => {
                self.record_workload(manifest, "deleted", None, Some("delete"))
                    .await?;
                self.store.remove(name).await.map_err(ApiError::internal)
            }
            Err(error) => {
                self.store
                    .transition(name, "deleting", "delete_failed", None)
                    .await
                    .map_err(ApiError::internal)?;
                self.record_workload(manifest, "failed", None, Some("fail"))
                    .await?;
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
            if entry.suspended != 0 || self.store.desired(&entry.name).await?.is_some() {
                continue;
            }
            let manifest = entry.manifest()?;
            let operation = match entry.status.as_str() {
                "deleting" => self.deprovision(&manifest).await,
                "provisioning" => self.provision(&manifest).await,
                "ready" if self.config.broker.deploy.mode == DeploymentMode::Host => {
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
