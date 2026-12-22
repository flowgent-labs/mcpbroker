mod mcp;

pub(super) use mcp::McpState;

use std::sync::Arc;

use axum::{
    extract::{Extension, Request},
    middleware::{self, Next},
    routing::get,
    Router,
};
use mcp_broker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::{self, Authenticator, ProtectedResource},
    route::response::limit_http,
};

pub(super) fn routes(
    state: Arc<McpState>,
    auth: Arc<Authenticator>,
    metrics: Arc<Metrics>,
    resource: String,
) -> Router {
    let metadata = {
        let auth = auth.clone();
        move |Extension(resource): Extension<ProtectedResource>| {
            let auth = auth.clone();
            async move { oidc::metadata(auth, resource.0).await }
        }
    };
    let max_bytes = state.response_limit();
    Router::new()
        .route("/mcp", get(mcp::get).post(mcp::post))
        .with_state(state)
        .route_layer(middleware::from_fn_with_state(auth, oidc::authenticate))
        .route_layer(middleware::from_fn(
            move |request: Request, next: Next| async move {
                limit_http(next.run(request).await, max_bytes).await
            },
        ))
        .route(
            "/.well-known/oauth-protected-resource",
            get(metadata.clone()),
        )
        .route("/.well-known/oauth-protected-resource/mcp", get(metadata))
        .route("/healthz", get(|| async { "ok" }))
        .layer(middleware::from_fn_with_state(metrics, metrics::record))
        .layer(Extension(ProtectedResource(resource)))
}
