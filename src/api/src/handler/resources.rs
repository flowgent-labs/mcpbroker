use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    Json,
};
use mcpbroker_common::{
    auth::oidc::Identity,
    model::resource::{AppliedResource, ApplyResource, KubernetesOwner},
    route::request::read_body,
};
use serde::de::DeserializeOwned;

use super::{
    error::{ApiError, ApiResult},
    ControlPlane,
};

pub(crate) async fn apply(
    State(app): State<ControlPlane>,
    Path(name): Path<String>,
    request: Request,
) -> ApiResult<Json<AppliedResource>> {
    let actor = super::operations::actor(&request);
    let apply = payload::<ApplyResource>(&app, request).await?;
    let resource = tokio::spawn(async move {
        let mut result = app.apply_resource(&name, apply, actor.as_deref()).await?;
        if result.endpoint.is_some() {
            if let Some(endpoint) = app.config.broker.deploy.public_endpoint(&name) {
                result.endpoint = Some(endpoint);
            }
        }
        Ok::<_, ApiError>(result)
    })
    .await
    .map_err(ApiError::internal)??;
    Ok(Json(resource))
}

pub(crate) async fn remove(
    State(app): State<ControlPlane>,
    Path(name): Path<String>,
    request: Request,
) -> ApiResult<StatusCode> {
    let actor = super::operations::actor(&request);
    let owner = payload::<KubernetesOwner>(&app, request).await?;
    tokio::spawn(async move { app.delete_resource(&name, owner, actor.as_deref()).await })
        .await
        .map_err(ApiError::internal)??;
    Ok(StatusCode::NO_CONTENT)
}

async fn payload<T: DeserializeOwned>(app: &ControlPlane, request: Request) -> ApiResult<T> {
    let server = &app.config.server;
    if let Some(scope) = &app.config.controller.api_required_scope {
        let permitted = request
            .extensions()
            .get::<Identity>()
            .is_some_and(|identity| identity.has_scope(scope));
        if !permitted {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "controller API scope is missing".into(),
            ));
        }
    }
    let bytes = read_body(
        request.into_body(),
        server.api.max_message_bytes,
        server.api.timeout,
    )
    .await
    .map_err(|status| ApiError(status, "unreadable request body".into()))?;
    serde_json::from_slice(&bytes).map_err(ApiError::bad)
}
