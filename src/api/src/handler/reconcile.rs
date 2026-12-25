use anyhow::{ensure, Result};
use axum::http::StatusCode;
use mcpbroker_common::{
    model::{
        resource::{AppliedResource, ApplyResource, KubernetesOwner},
        validate_name, DeploymentMode, Manifest,
    },
    storage::{DesiredResource, VirtualServerRecord},
};

use super::{
    error::{ApiError, ApiResult},
    lifecycle::ControlPlane,
    manifest,
};

impl ControlPlane {
    pub(super) async fn apply_resource(
        &self,
        name: &str,
        mut request: ApplyResource,
    ) -> ApiResult<AppliedResource> {
        validate_name(name).map_err(ApiError::bad)?;
        let owner = request.owner.key().map_err(ApiError::bad)?;
        if name != request.manifest.metadata.name || request.generation < 1 {
            return Err(ApiError::bad(
                "resource name or Kubernetes generation is invalid",
            ));
        }
        if request
            .manifest
            .metadata
            .namespace
            .as_ref()
            .is_some_and(|ns| ns != &request.owner.namespace)
        {
            return Err(ApiError::bad(
                "resource namespace does not match its Kubernetes owner",
            ));
        }
        request.manifest.metadata.namespace = Some(request.owner.namespace.clone());
        request.manifest.validate().map_err(ApiError::bad)?;
        manifest::validate(&self.config, &request.manifest).map_err(ApiError::bad)?;

        let _guard = self.lock(name).await;
        let active = self.store.get(name).await.map_err(ApiError::internal)?;
        if active
            .as_ref()
            .is_some_and(|entry| entry.management_owner.as_deref() != Some(owner.as_str()))
        {
            return Err(owner_conflict());
        }
        let previous = self.store.desired(name).await.map_err(ApiError::internal)?;
        let replacing = if let Some(previous) = &previous {
            if previous.owner == owner {
                if previous.is_deleted() || previous.generation > request.generation {
                    return Err(ApiError(
                        StatusCode::CONFLICT,
                        "Kubernetes resource event is stale".into(),
                    ));
                }
                None
            } else if previous.is_deleted()
                && active.is_none()
                && request.owner.matches_namespace(&previous.owner)
            {
                Some(previous.owner.as_str())
            } else {
                return Err(owner_conflict());
            }
        } else {
            None
        };
        if !self
            .store
            .set_resource(&request.manifest, &owner, request.generation, replacing)
            .await
            .map_err(ApiError::internal)?
        {
            return Err(owner_conflict());
        }
        self.reconcile_name(name, false).await
    }

    pub(super) async fn delete_resource(
        &self,
        name: &str,
        owner: KubernetesOwner,
    ) -> ApiResult<()> {
        validate_name(name).map_err(ApiError::bad)?;
        let owner = owner.key().map_err(ApiError::bad)?;
        let _guard = self.lock(name).await;
        let desired = self.store.desired(name).await.map_err(ApiError::internal)?;
        if desired.is_some_and(|desired| desired.owner == owner) {
            self.store
                .mark_resource_deleted(name, &owner)
                .await
                .map_err(ApiError::internal)?;
            self.reconcile_name(name, false).await?;
        }
        Ok(())
    }

    pub(crate) async fn reconcile_resources(&self, restore_host: bool) -> Result<()> {
        for name in self.store.all_desired().await? {
            let _guard = self.lock(&name).await;
            if let Err(error) = self.reconcile_name(&name, restore_host).await {
                tracing::warn!(
                    resource = name,
                    error = error.1,
                    "virtual MCP resource reconciliation failed"
                );
            }
        }
        Ok(())
    }

    async fn reconcile_name(&self, name: &str, restore_host: bool) -> ApiResult<AppliedResource> {
        let Some(desired) = self.store.desired(name).await.map_err(ApiError::internal)? else {
            return Ok(AppliedResource { endpoint: None });
        };
        let active = self.store.get(name).await.map_err(ApiError::internal)?;
        if active
            .as_ref()
            .is_some_and(|entry| entry.management_owner.as_deref() != Some(desired.owner.as_str()))
        {
            return Err(owner_conflict());
        }
        let manifest = desired_manifest(&desired).map_err(ApiError::bad)?;
        let Some(manifest) = manifest else {
            if let Some(entry) = active {
                self.stop_resource(entry).await?;
            }
            return Ok(AppliedResource { endpoint: None });
        };
        if let Some(entry) = active {
            let current = entry.manifest().map_err(ApiError::internal)?;
            let same = serde_json::to_value(&current).map_err(ApiError::internal)?
                == serde_json::to_value(&manifest).map_err(ApiError::internal)?;
            if same
                && entry.status == "ready"
                && !(restore_host && manifest.spec.deployment == DeploymentMode::Host)
            {
                return Ok(AppliedResource {
                    endpoint: entry.endpoint,
                });
            }
            manifest.validate().map_err(ApiError::bad)?;
            manifest::validate(&self.config, &manifest).map_err(ApiError::bad)?;
            if same && entry.status == "ready" {
                self.change_status(&entry, "provisioning").await?;
                self.provision(&manifest).await?;
                return self.applied_resource(name).await;
            }
            if same && entry.status == "provisioning" {
                self.provision(&manifest).await?;
                return self.applied_resource(name).await;
            }
            self.stop_resource(entry).await?;
        } else {
            manifest.validate().map_err(ApiError::bad)?;
            manifest::validate(&self.config, &manifest).map_err(ApiError::bad)?;
        }
        if !self
            .store
            .reserve(&manifest, Some((&desired.owner, desired.generation)))
            .await
            .map_err(ApiError::internal)?
        {
            return Err(owner_conflict());
        }
        self.provision(&manifest).await?;
        self.applied_resource(name).await
    }

    async fn change_status(&self, entry: &VirtualServerRecord, status: &str) -> ApiResult<()> {
        if !self
            .store
            .transition(
                &entry.name,
                &entry.status,
                status,
                entry.endpoint.as_deref(),
            )
            .await
            .map_err(ApiError::internal)?
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "server is changing state".into(),
            ));
        }
        Ok(())
    }

    async fn stop_resource(&self, entry: VirtualServerRecord) -> ApiResult<()> {
        if entry.status != "deleting" {
            self.change_status(&entry, "deleting").await?;
        }
        self.deprovision(&entry.manifest().map_err(ApiError::internal)?)
            .await
    }

    async fn applied_resource(&self, name: &str) -> ApiResult<AppliedResource> {
        let entry = self
            .store
            .get(name)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::missing)?;
        Ok(AppliedResource {
            endpoint: entry.endpoint,
        })
    }
}

fn desired_manifest(desired: &DesiredResource) -> Result<Option<Manifest>> {
    let manifest = desired.manifest()?;
    if let Some(manifest) = &manifest {
        ensure!(
            manifest.metadata.name == desired.name,
            "desired resource name does not match its manifest"
        );
    }
    Ok(manifest)
}

fn owner_conflict() -> ApiError {
    ApiError(
        StatusCode::CONFLICT,
        "virtual MCP server is managed by another source".into(),
    )
}
