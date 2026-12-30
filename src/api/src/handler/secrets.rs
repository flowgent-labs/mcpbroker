use axum::{
    extract::{Request, State},
    http::StatusCode,
    Json,
};
use mcpbroker_common::{
    route::request::read_body,
    storage::{SecretSummary, SecretValues},
};
use serde::Deserialize;

use super::{
    error::{ApiError, ApiResult},
    ControlPlane,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewSecret {
    name: String,
    values: SecretValues,
}

pub(crate) async fn list(State(app): State<ControlPlane>) -> ApiResult<Json<Vec<SecretSummary>>> {
    Ok(Json(
        app.store.list_secrets().await.map_err(ApiError::internal)?,
    ))
}

pub(crate) async fn create(
    State(app): State<ControlPlane>,
    request: Request,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let role = &app.config.server.api;
    let bytes = read_body(
        request.into_body(),
        role.max_message_bytes.min(1024 * 1024),
        role.timeout,
    )
    .await
    .map_err(|status| ApiError(status, "unreadable secret request".into()))?;
    let input: NewSecret =
        serde_json::from_slice(&bytes).map_err(|_| ApiError::bad("invalid VMS secret request"))?;
    if app.config.broker.master_key.is_empty() {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "broker.master_key is required to store VMS secrets".into(),
        ));
    }
    let stored = app
        .store
        .create_secret(&input.name, &input.values, &app.config.broker.master_key)
        .await
        .map_err(ApiError::bad)?;
    if !stored {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "VMS secret name already exists".into(),
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({"name": input.name})),
    ))
}
