use std::{sync::Arc, time::Duration};

use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use mcp_broker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::{self, Authenticator},
    route::{request::origin_allowed, response::limit_http},
};
use serde_json::json;
use tower_http::services::{ServeDir, ServeFile};

use crate::handler::{
    console_settings, create, delete, details, list, preview, resources, ControlPlane,
};

pub(super) fn routes(
    state: ControlPlane,
    auth: Arc<Authenticator>,
    metrics: Arc<Metrics>,
) -> Router {
    let index = state.config.broker.settings.web_root.join("index.html");
    let router = Router::new()
        .route("/servers", get(list).post(create))
        .route("/servers/{name}", get(details).delete(delete))
        .route("/openapi/preview", post(preview))
        .route(
            "/resources/{name}",
            put(resources::apply).delete(resources::remove),
        )
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(middleware::from_fn_with_state(
            state.clone(),
            management_limits,
        ))
        .layer(middleware::from_fn_with_state(auth, oidc::authenticate))
        .with_state(state.clone());
    let public = Router::new()
        .route("/api/config", get(console_settings))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(state.clone())
        .nest("/api", router)
        .layer(middleware::from_fn_with_state(metrics, metrics::record));
    if index.is_file() {
        [
            "/",
            "/servers",
            "/servers/create",
            "/access-management",
            "/oidc/callback",
        ]
        .into_iter()
        .fold(public, |router, path| {
            router.route_service(path, ServeFile::new(index.clone()))
        })
        .fallback_service(ServeDir::new(&state.config.broker.settings.web_root))
    } else {
        public
    }
}

async fn management_limits(
    State(app): State<ControlPlane>,
    request: Request,
    next: Next,
) -> Response {
    let cfg = &app.config.server;
    if !origin_allowed(request.headers(), &app.config.broker.allowed_origins) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(_permit) = app.requests.try_acquire() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":"management concurrency limit reached"})),
        )
            .into_response();
    };
    let timeout = app.config.broker.settings.write_timeout_seconds;
    let response = if timeout == 0 {
        next.run(request).await
    } else {
        match tokio::time::timeout(Duration::from_secs(timeout), next.run(request)).await {
            Ok(result) => result,
            Err(_) => (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({"error":"management request timed out"})),
            )
                .into_response(),
        }
    };
    limit_http(response, cfg.api.response_max_message_bytes).await
}
