use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

pub(crate) type ApiResult<T> = std::result::Result<T, ApiError>;

pub(crate) struct ApiError(pub(super) StatusCode, pub(super) String);

impl ApiError {
    pub(super) fn bad(error: impl std::fmt::Display) -> Self {
        Self(StatusCode::BAD_REQUEST, error.to_string())
    }
    pub(super) fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!(%error, "management operation failed");
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "management operation failed".into(),
        )
    }
    pub(super) fn missing() -> Self {
        Self(StatusCode::NOT_FOUND, "virtual MCP server not found".into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
