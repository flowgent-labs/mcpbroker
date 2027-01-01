use anyhow::Result;
use axum::{
    extract::{Extension, Path as RoutePath, Request, State},
    http::StatusCode,
    Json,
};
use mcpbroker_common::{
    auth::oidc::Identity,
    model::{validate_name, DeploymentMode, Manifest},
    route::request::read_body,
    storage::VirtualServerRecord,
};
use serde::Serialize;
use serde_json::{json, Value};

use super::{
    error::{ApiError, ApiResult},
    manifest, ControlPlane,
};

#[derive(Serialize)]
pub(crate) struct ServerSummary {
    name: String,
    description: String,
    deployment: DeploymentMode,
    source: String,
    management_origin: Option<&'static str>,
    status: String,
    endpoint: Option<String>,
    created_at: String,
    updated_at: String,
    native_tools: usize,
    virtual_tools: usize,
}

fn summary(
    entry: VirtualServerRecord,
    deploy: &mcpbroker_common::config::DeployConfig,
) -> Result<ServerSummary> {
    let manifest = entry.manifest()?;
    let endpoint = entry
        .endpoint
        .map(|endpoint| deploy.public_endpoint(&entry.name).unwrap_or(endpoint));
    Ok(ServerSummary {
        name: entry.name,
        description: manifest.description().into(),
        deployment: deploy.mode,
        source: entry.source,
        management_origin: entry.management_owner.as_deref().map(|owner| {
            if owner == mcpbroker_common::model::resource::MIGRATION_OWNER {
                "migration"
            } else {
                "kubernetes"
            }
        }),
        status: if entry.suspended != 0 && entry.status == "pending" {
            "stopped".into()
        } else {
            entry.status
        },
        endpoint,
        created_at: entry.created_at,
        updated_at: entry.updated_at,
        native_tools: manifest
            .spec
            .native_tools
            .iter()
            .filter(|tool| tool.exposed)
            .count(),
        virtual_tools: manifest
            .spec
            .virtual_tools
            .iter()
            .filter(|tool| tool.enabled)
            .count(),
    })
}

pub(crate) async fn console_settings(State(app): State<ControlPlane>) -> Json<Value> {
    let server = &app.config.server;
    let broker = &app.config.broker;
    let integration = &broker.authguard_integration;
    let remote = if !integration.enabled {
        ""
    } else if broker.authguard_remote.is_empty() {
        "/auth/assets/authguard-remoteEntry.js"
    } else {
        &broker.authguard_remote
    };
    Json(json!({
        "mode":if broker.allow_local_commands { "local" } else { "online" },
        "oidc":broker.auth.oidc,"deploymentMode":broker.deploy.mode,
        "authguardRemote":remote,"authguardIntegration":integration.enabled,"authguardBrowserSession":integration.browser_session,"performance":{
            "read_timeout_seconds":server.broker.timeout.as_secs(),"write_timeout_seconds":server.broker.write_timeout.as_secs(),
            "idle_timeout_seconds":server.broker.idle_timeout.as_secs(),"max_concurrency":server.broker.max_in_flight_requests
        }
    }))
}

pub(crate) async fn list(State(app): State<ControlPlane>) -> ApiResult<Json<Vec<ServerSummary>>> {
    let entries = app.store.list().await.map_err(ApiError::internal)?;
    let servers = entries
        .into_iter()
        .map(|entry| summary(entry, &app.config.broker.deploy))
        .collect::<Result<_>>()
        .map_err(ApiError::internal)?;
    Ok(Json(servers))
}

pub(crate) async fn details(
    State(app): State<ControlPlane>,
    RoutePath(name): RoutePath<String>,
) -> ApiResult<Json<ServerSummary>> {
    let entry = app
        .store
        .get(&name)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::missing)?;
    Ok(Json(
        summary(entry, &app.config.broker.deploy).map_err(ApiError::internal)?,
    ))
}

pub(crate) async fn preview(
    State(app): State<ControlPlane>,
    request: Request,
) -> ApiResult<Json<Manifest>> {
    let bytes = read(&app, request).await?;
    let request = serde_json::from_slice(&bytes).map_err(ApiError::bad)?;
    let manifest = manifest::from_openapi(request, true).map_err(ApiError::bad)?;
    manifest::validate(&app.config, &manifest).map_err(ApiError::bad)?;
    Ok(Json(manifest))
}

pub(crate) async fn create(
    State(app): State<ControlPlane>,
    request: Request,
) -> ApiResult<(StatusCode, Json<ServerSummary>)> {
    let actor = super::operations::actor(&request);
    let content = request
        .headers()
        .get("content-type")
        .and_then(|header| header.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = read(&app, request).await?;
    let deploy = app.config.broker.deploy.clone();
    let manifest = tokio::task::spawn_blocking(move || manifest::parse(&content, &bytes))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::bad)?;
    manifest::validate(&app.config, &manifest).map_err(ApiError::bad)?;
    let entry = tokio::spawn(async move {
        let name = manifest.metadata.name.clone();
        let result = app.create(manifest).await;
        app.store
            .audit(
                actor.as_deref(),
                "create",
                &name,
                if result.is_ok() { "ok" } else { "failed" },
            )
            .await
            .map_err(ApiError::internal)?;
        result
    })
    .await
    .map_err(ApiError::internal)??;
    Ok((
        StatusCode::CREATED,
        Json(summary(entry, &deploy).map_err(ApiError::internal)?),
    ))
}

pub(crate) async fn delete(
    State(app): State<ControlPlane>,
    RoutePath(name): RoutePath<String>,
    identity: Option<Extension<Identity>>,
) -> ApiResult<StatusCode> {
    validate_name(&name).map_err(ApiError::bad)?;
    tokio::spawn(async move {
        let result = app.delete(&name).await;
        let actor = identity
            .as_ref()
            .and_then(|identity| identity.0 .0.get("sub"))
            .and_then(Value::as_str);
        app.store
            .audit(
                actor,
                "delete",
                &name,
                if result.is_ok() { "ok" } else { "failed" },
            )
            .await
            .map_err(ApiError::internal)?;
        result
    })
    .await
    .map_err(ApiError::internal)??;
    Ok(StatusCode::NO_CONTENT)
}

async fn read(app: &ControlPlane, request: Request) -> ApiResult<axum::body::Bytes> {
    let config = &app.config.server;
    read_body(
        request.into_body(),
        config.api.max_message_bytes,
        config.api.timeout,
    )
    .await
    .map_err(|status| ApiError(status, "unreadable request body".into()))
}
