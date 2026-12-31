use axum::{
    extract::{Path, Query, Request, State},
    http::StatusCode,
    Json,
};
use mcpbroker_common::{
    auth::oidc::Identity,
    model::{redaction, resource::AppliedResource, validate_name, DeploymentMode, Manifest},
    storage::{DeploymentUpdate, DesiredResource, RelayHeartbeat, VirtualServerRecord},
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    error::{ApiError, ApiResult},
    manifest, ControlPlane,
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Page {
    server: String,
    filter: String,
    status: String,
    limit: Option<i64>,
    offset: Option<i64>,
}

impl Page {
    fn bounds(&self) -> (i64, i64) {
        (
            self.limit.unwrap_or(40).clamp(1, 100),
            self.offset.unwrap_or(0).clamp(0, 10_000),
        )
    }
}

pub async fn inventory(
    State(app): State<ControlPlane>,
    Path(kind): Path<String>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    if !matches!(kind.as_str(), "backends" | "native-tools" | "virtual-tools") {
        return Err(ApiError::missing());
    }
    let (limit, offset) = page.bounds();
    let search = if page.filter.is_empty() {
        String::new()
    } else {
        format!("%{}%", page.filter.to_lowercase())
    };
    let rows = app
        .store
        .inventory(&kind, &page.server, &search, limit, offset)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!(rows)))
}

pub async fn workloads(
    State(app): State<ControlPlane>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    let (limit, offset) = page.bounds();
    Ok(Json(json!(app
        .store
        .deployments(&page.server, &page.status, limit, offset)
        .await
        .map_err(ApiError::internal)?)))
}

pub async fn history(
    State(app): State<ControlPlane>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    let (limit, offset) = page.bounds();
    Ok(Json(json!(app
        .store
        .deployment_events(&page.server, &page.filter, limit, offset)
        .await
        .map_err(ApiError::internal)?)))
}

pub async fn alerts(
    State(app): State<ControlPlane>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    let (limit, offset) = page.bounds();
    let values = app
        .store
        .alerts(&page.status, limit, offset)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!(values)))
}

pub async fn audit_events(
    State(app): State<ControlPlane>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    let (limit, offset) = page.bounds();
    Ok(Json(json!(app
        .store
        .audit_events(&page.server, limit, offset)
        .await
        .map_err(ApiError::internal)?)))
}

pub async fn relay_transports(State(app): State<ControlPlane>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(app
        .store
        .relay_transports()
        .await
        .map_err(ApiError::internal)?)))
}

pub async fn relay_nodes(
    State(app): State<ControlPlane>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    let (limit, offset) = page.bounds();
    app.store
        .expire_relay_nodes(chrono::Utc::now().timestamp())
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!(app
        .store
        .relay_nodes(&page.filter, &page.status, limit, offset)
        .await
        .map_err(ApiError::internal)?)))
}

pub async fn heartbeat(
    State(app): State<ControlPlane>,
    Json(beat): Json<RelayHeartbeat>,
) -> ApiResult<StatusCode> {
    let expires = chrono::Utc::now().timestamp().saturating_add(
        app.config
            .relayer
            .heartbeat
            .offline_after
            .as_secs()
            .min(i64::MAX as u64) as i64,
    );
    app.store
        .heartbeat(beat, expires)
        .await
        .map_err(ApiError::bad)?;
    Ok(StatusCode::NO_CONTENT)
}

fn editable(entry: &VirtualServerRecord) -> bool {
    entry.source == "online" && entry.management_owner.is_none()
}

fn ownership() -> ApiError {
    ApiError(
        StatusCode::CONFLICT,
        "update this server through its owning configuration source".into(),
    )
}

fn editable_document(manifest: &Manifest) -> anyhow::Result<Value> {
    let mut document = serde_json::to_value(manifest)?;
    if let Some(spec) = document["spec"].as_object_mut() {
        spec.remove("resolvedNativeTools");
    }
    Ok(document)
}

fn show(manifest: &Manifest, editable: bool) -> anyhow::Result<String> {
    let mut document = if editable {
        editable_document(manifest)?
    } else {
        serde_json::to_value(manifest)?
    };
    redaction::redact(&mut document);
    Ok(serde_yaml::to_string(&document)?)
}

pub async fn server_manifest(
    State(app): State<ControlPlane>,
    Path(name): Path<String>,
) -> ApiResult<Json<Value>> {
    let entry = app.entry(&name).await?;
    let applied = entry.manifest().map_err(ApiError::internal)?;
    let desired = app.store.desired(&name).await.map_err(ApiError::internal)?;
    let current = desired
        .as_ref()
        .map(DesiredResource::manifest)
        .transpose()
        .map_err(ApiError::internal)?
        .flatten();
    let authorized = editable(&entry)
        && desired
            .as_ref()
            .is_none_or(|desired| desired.owner == "console");
    Ok(Json(json!({
        "name":name,"editable":authorized,"status":if entry.suspended != 0 && entry.status == "pending" {"stopped"} else {&entry.status},
        "desired_generation":entry.desired_generation.unwrap_or(0),"applied_generation":entry.applied_generation,
        "applied_manifest":show(&applied,false).map_err(ApiError::internal)?,
        "desired_manifest":current.as_ref().map(|m| show(m,true)).transpose().map_err(ApiError::internal)?,
        "editable_manifest":show(current.as_ref().unwrap_or(&applied),true).map_err(ApiError::internal)?
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEdit {
    generation: i64,
    yaml: String,
}

pub async fn update_manifest(
    State(app): State<ControlPlane>,
    Path(name): Path<String>,
    request: Request,
) -> ApiResult<(StatusCode, Json<Value>)> {
    validate_name(&name).map_err(ApiError::bad)?;
    let actor = actor(&request);
    let config = &app.config.server.api;
    let body = mcpbroker_common::route::request::read_body(
        request.into_body(),
        config.max_message_bytes,
        config.timeout,
    )
    .await
    .map_err(|status| ApiError(status, "unreadable manifest request".into()))?;
    let change: ManifestEdit = serde_json::from_slice(&body).map_err(ApiError::bad)?;
    if !(0..i64::MAX).contains(&change.generation) {
        return Err(ApiError::bad("invalid manifest generation"));
    }
    let guard = app.lock(&name).await;
    let entry = app.entry(&name).await?;
    if !editable(&entry) {
        return Err(ownership());
    }
    let baseline = app
        .store
        .desired(&name)
        .await
        .map_err(ApiError::internal)?
        .and_then(|stored| stored.manifest().transpose())
        .transpose()
        .map_err(ApiError::internal)?
        .unwrap_or(entry.manifest().map_err(ApiError::internal)?);
    let expected_name = name.clone();
    let definition = tokio::task::spawn_blocking(move || -> anyhow::Result<Manifest> {
        let mut document = serde_yaml::from_str(&change.yaml)?;
        redaction::restore(&mut document, &editable_document(&baseline)?)?;
        let parsed: Manifest = serde_json::from_value(document)?;
        anyhow::ensure!(
            parsed.metadata.name == expected_name,
            "manifest name does not match the resource"
        );
        manifest::validate_definition(&parsed)?;
        Ok(parsed)
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(ApiError::bad)?;
    manifest::validate(&app.config, &definition).map_err(ApiError::bad)?;
    let generation = app
        .store
        .stage_console(&name, change.generation, &definition)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| {
            ApiError(
                StatusCode::CONFLICT,
                "manifest generation changed or the resource is busy".into(),
            )
        })?;
    app.store
        .audit(actor.as_deref(), "update", &name, "ok")
        .await
        .map_err(ApiError::internal)?;
    drop(guard);
    tokio::spawn(async move {
        let _guard = app.lock(&name).await;
        if let Some(desired) = app.store.desired(&name).await.ok().flatten() {
            if desired.owner == "console" {
                let _ = app.reconcile_console(&name, &desired, false).await;
            }
        }
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"desired_generation":generation})),
    ))
}

pub async fn workload_action(
    State(app): State<ControlPlane>,
    Path((id, action)): Path<(String, String)>,
    request: Request,
) -> ApiResult<StatusCode> {
    let actor = actor(&request);
    if !matches!(action.as_str(), "stop" | "restart" | "rollback") {
        return Err(ApiError::missing());
    }
    let workload = app
        .store
        .deployment(&id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::missing)?;
    tokio::spawn(async move {
        let name = workload.server;
        let _guard = app.lock(&name).await;
        let entry = app.entry(&name).await?;
        if !editable(&entry) {
            return Err(ownership());
        }
        let applied = entry.manifest().map_err(ApiError::internal)?;
        if workload.deployer != deployer_name(app.config.broker.deploy.mode) && action != "rollback"
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "this workload is no longer current".into(),
            ));
        }
        app.store
            .audit(actor.as_deref(), &action, &name, "ok")
            .await
            .map_err(ApiError::internal)?;
        if action == "rollback" {
            let generation = app
                .store
                .stage_console(&name, entry.desired_generation.unwrap_or(0), &applied)
                .await
                .map_err(ApiError::internal)?
                .ok_or_else(ownership)?;
            app.store
                .suspend(&name, false)
                .await
                .map_err(ApiError::internal)?;
            app.replace_console(&applied, &applied, generation, "rollback")
                .await?;
        } else {
            app.store
                .suspend(&name, action == "stop")
                .await
                .map_err(ApiError::internal)?;
            if action == "stop" {
                if let Err(error) = app.stop_workload(&applied, "stopped", "manual_stop").await {
                    app.store
                        .transition(&name, "pending", "failed", None)
                        .await
                        .map_err(ApiError::internal)?;
                    return Err(error);
                }
            } else if let Some(desired) =
                app.store.desired(&name).await.map_err(ApiError::internal)?
            {
                app.reconcile_console(&name, &desired, true).await?;
            } else {
                app.stop_workload(&applied, "stopped", "restart").await?;
                app.provision(&applied).await?;
            }
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(ApiError::internal)?
}

pub(super) fn actor(request: &Request) -> Option<String> {
    request.extensions().get::<Identity>()?.0["sub"]
        .as_str()
        .map(|name| name.chars().take(256).collect())
}

fn deployer_name(mode: DeploymentMode) -> &'static str {
    match mode {
        DeploymentMode::Host => "host",
        DeploymentMode::Docker => "docker",
        DeploymentMode::Kubernetes => "k8s_envoy",
    }
}

impl ControlPlane {
    pub(super) async fn entry(&self, name: &str) -> ApiResult<VirtualServerRecord> {
        self.store
            .get(name)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::missing)
    }

    pub(super) async fn record_workload(
        &self,
        manifest: &Manifest,
        status: &str,
        endpoint: Option<&str>,
        event: Option<&str>,
    ) -> ApiResult<()> {
        let name = &manifest.metadata.name;
        let mode = self.config.broker.deploy.mode;
        let workload =
            crate::deploy::named_workload(name, mode, &self.config).map_err(ApiError::internal)?;
        self.store
            .record_deployment(DeploymentUpdate {
                server: name,
                deployer: deployer_name(mode),
                workload: &workload,
                status,
                endpoint,
                event,
                message: None,
                namespace: (mode == DeploymentMode::Kubernetes)
                    .then_some(self.config.controller.namespace.as_str()),
            })
            .await
            .map_err(ApiError::internal)
    }

    async fn stop_workload(&self, manifest: &Manifest, status: &str, event: &str) -> ApiResult<()> {
        let result = self
            .deployers
            .select(self.config.broker.deploy.mode)
            .stop(&manifest.metadata.name, &self.config)
            .await;
        if result.is_err() {
            self.record_workload(manifest, "failed", None, Some("fail"))
                .await?;
            return Err(ApiError(
                StatusCode::BAD_GATEWAY,
                "workload could not be stopped".into(),
            ));
        }
        self.record_workload(manifest, status, None, Some(event))
            .await
    }

    pub(super) async fn reconcile_console(
        &self,
        name: &str,
        desired: &DesiredResource,
        restore_host: bool,
    ) -> ApiResult<AppliedResource> {
        let entry = self.entry(name).await?;
        if !editable(&entry) {
            return Err(ownership());
        }
        let applied = entry.manifest().map_err(ApiError::internal)?;
        if entry.status == "deleting" {
            self.deprovision(&applied).await?;
            return Ok(AppliedResource { endpoint: None });
        }
        if entry.suspended != 0
            || (!restore_host
                && entry.status == "failed"
                && entry.attempted_generation == desired.generation)
            || (entry.applied_generation == desired.generation
                && entry.status == "ready"
                && !(restore_host && self.config.broker.deploy.mode == DeploymentMode::Host))
        {
            return Ok(AppliedResource {
                endpoint: entry.endpoint,
            });
        }
        let definition = desired
            .manifest()
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::missing)?;
        manifest::validate(&self.config, &definition).map_err(ApiError::bad)?;
        self.replace_console(&applied, &definition, desired.generation, "update")
            .await
    }

    async fn replace_console(
        &self,
        applied: &Manifest,
        desired: &Manifest,
        generation: i64,
        event: &str,
    ) -> ApiResult<AppliedResource> {
        let name = &applied.metadata.name;
        if !self
            .store
            .claim_console(name, generation)
            .await
            .map_err(ApiError::internal)?
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "desired revision changed".into(),
            ));
        }
        if let Err(error) = self.stop_workload(applied, "stopped", "stop").await {
            self.store
                .transition(name, "provisioning", "failed", None)
                .await
                .map_err(ApiError::internal)?;
            return Err(error);
        }
        self.record_workload(desired, "provisioning", None, None)
            .await?;
        let started = self.start_workload(desired).await;
        match started {
            Ok(crate::deploy::StartedBroker {
                endpoint,
                native_tools,
            }) => {
                let mut resolved = desired.clone();
                if let Some(tools) = native_tools {
                    resolved.spec.native_tools = tools;
                }
                self.store
                    .finish_console(&resolved, generation, &endpoint)
                    .await
                    .map_err(ApiError::internal)?;
                self.record_workload(desired, "running", Some(&endpoint), Some(event))
                    .await?;
                Ok(AppliedResource {
                    endpoint: Some(endpoint),
                })
            }
            Err(_) => {
                let _ = self
                    .deployers
                    .select(self.config.broker.deploy.mode)
                    .stop(name, &self.config)
                    .await;
                self.store
                    .transition(name, "provisioning", "failed", None)
                    .await
                    .map_err(ApiError::internal)?;
                self.record_workload(desired, "failed", None, Some("fail"))
                    .await?;
                Err(ApiError(
                    StatusCode::BAD_GATEWAY,
                    "desired workload did not become ready".into(),
                ))
            }
        }
    }
}
