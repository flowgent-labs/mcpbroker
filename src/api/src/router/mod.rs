mod authguard;
mod vms;

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get, post, put},
    Json, Router,
};
use mcpbroker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::Authenticator,
    route::{request::origin_allowed, response::limit_http},
};
use serde_json::json;
use tower_http::services::{ServeDir, ServeFile};

use crate::handler::{
    console_settings, create, delete, details, list, operations, preview, resources, secrets,
    telemetry, ControlPlane,
};

pub(super) fn routes(
    state: ControlPlane,
    auth: Arc<Authenticator>,
    metrics: Arc<Metrics>,
) -> anyhow::Result<Router> {
    let index = state.config.broker.web_root.join("index.html");
    let settings = &state.config.broker.authguard_integration;
    let auth = authguard::ManagementAuth::new(auth, settings)?;
    let proxy = authguard::ManagementProxy::new(
        settings,
        state.config.server.api.clone(),
        &state.config.secrets,
    )?;
    let router = Router::new()
        .route("/servers", get(list).post(create))
        .route("/secrets", get(secrets::list).post(secrets::create))
        .route("/servers/{name}", get(details).delete(delete))
        .route(
            "/servers/{name}/manifest",
            get(operations::server_manifest).put(operations::update_manifest),
        )
        .route("/catalog/{kind}", get(operations::inventory))
        .route("/deployments/workloads", get(operations::workloads))
        .route(
            "/deployments/workloads/{id}/{action}",
            post(operations::workload_action),
        )
        .route("/deployments/history", get(operations::history))
        .route("/relay/transports", get(operations::relay_transports))
        .route("/relay/nodes", get(operations::relay_nodes))
        .route("/relay/nodes/heartbeat", post(operations::heartbeat))
        .route("/observability/alerts", get(operations::alerts))
        .route(
            "/observability/alerts/external",
            get(telemetry::external_alerts),
        )
        .route("/observability/metrics/{metric}", get(telemetry::metrics))
        .route("/observability/traces", get(telemetry::traces))
        .route("/observability/traces/{id}", get(telemetry::trace))
        .route("/dashboard", get(telemetry::dashboard))
        .route("/audit/events", get(operations::audit_events))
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
        .layer(middleware::from_fn_with_state(
            auth.clone(),
            authguard::authenticate,
        ))
        .with_state(state.clone());
    let mut public = Router::new()
        .route("/api/config", get(console_settings))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(state.clone())
        .nest("/api", router);
    if let Some(proxy) = proxy {
        public = public.merge(
            Router::new()
                .route("/auth/management/api/{*path}", any(authguard::management))
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    management_limits,
                ))
                .layer(middleware::from_fn_with_state(
                    auth,
                    authguard::authenticate,
                ))
                .with_state(proxy),
        );
    }
    let public = public.layer(middleware::from_fn_with_state(metrics, metrics::record));
    let mut public = public;
    let public = if index.is_file() {
        if settings.enabled {
            public = public
                .route_service("/access-management", ServeFile::new(index.clone()))
                .route_service("/profile", ServeFile::new(index.clone()));
        }
        [
            "/",
            "/servers",
            "/servers/create",
            "/servers/{*page}",
            "/console/{*page}",
            "/oidc/callback",
        ]
        .into_iter()
        .fold(public, |router, path| {
            router.route_service(path, ServeFile::new(index.clone()))
        })
        .fallback_service(ServeDir::new(&state.config.broker.web_root))
    } else {
        public
    };
    let public = if state.config.broker.deploy.mode
        != mcpbroker_common::model::DeploymentMode::Kubernetes
        && !state.config.broker.deploy.domain.is_empty()
    {
        Router::new()
            .fallback_service(public)
            .layer(middleware::from_fn_with_state(
                (
                    state.clone(),
                    reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .build()?,
                ),
                vms::route,
            ))
    } else {
        public
    };
    Ok(public)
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
    let timeout = cfg.api.write_timeout;
    let response = if timeout.is_zero() {
        next.run(request).await
    } else {
        match tokio::time::timeout(timeout, next.run(request)).await {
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
