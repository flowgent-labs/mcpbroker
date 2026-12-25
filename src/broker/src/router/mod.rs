mod mcp;

pub(super) use mcp::McpState;

use std::sync::Arc;

use axum::{
    extract::{DefaultBodyLimit, Extension, Path, Request},
    middleware::{self, Next},
    routing::{get, post},
    Router,
};
use mcpbroker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::{self, Authenticator, ProtectedResource},
    route::response::limit_http,
};

use crate::{artifact::Artifacts, tfs::Tfs};

pub(super) fn routes(
    state: Arc<McpState>,
    auth: Arc<Authenticator>,
    metrics: Arc<Metrics>,
    resource: String,
    artifacts: Option<Arc<Artifacts>>,
    tfs: Option<Arc<Tfs>>,
) -> Router {
    let metadata = {
        let auth = auth.clone();
        move |Extension(resource): Extension<ProtectedResource>| {
            let auth = auth.clone();
            async move { oidc::metadata(auth, resource.0).await }
        }
    };
    let max_bytes = state.response_limit();
    let mut rpc = Router::new()
        .route("/mcp", get(mcp::get).post(mcp::post))
        .with_state(state)
        .route_layer(middleware::from_fn(
            move |request: Request, next: Next| async move {
                limit_http(next.run(request).await, max_bytes).await
            },
        ));
    if let Some(tfs) = &tfs {
        let upload = {
            let tfs = tfs.clone();
            move |Path(name): Path<String>, request: Request| {
                let tfs = tfs.clone();
                async move { tfs.upload(&name, request).await }
            }
        };
        let download = {
            let tfs = tfs.clone();
            move |Path(name): Path<String>| {
                let tfs = tfs.clone();
                async move { tfs.download_upload(&name).await }
            }
        };
        rpc = rpc
            .route(
                "/_/tfs/upload/{name}",
                post(upload.clone()).put(upload.clone()),
            )
            .route("/mcp/_/tfs/upload/{name}", post(upload.clone()).put(upload))
            .route("/_/tfs/download/{name}", get(download.clone()))
            .route("/mcp/_/tfs/download/{name}", get(download))
            .layer(DefaultBodyLimit::max(tfs.limit().saturating_add(64 * 1024)));
    }
    let mut router = rpc
        .route_layer(middleware::from_fn_with_state(auth, oidc::authenticate))
        .route(
            "/.well-known/oauth-protected-resource",
            get(metadata.clone()),
        )
        .route("/.well-known/oauth-protected-resource/mcp", get(metadata))
        .route("/healthz", get(|| async { "ok" }));
    if let Some(artifacts) = artifacts {
        router = router.layer(middleware::from_fn(move |request: Request, next: Next| {
            artifacts.clone().serve(request, next)
        }));
    }
    if let Some(tfs) = tfs {
        router = router.layer(middleware::from_fn(move |request: Request, next: Next| {
            let tfs = tfs.clone();
            async move { tfs.serve_signed(request, next).await }
        }));
    }
    router
        .layer(middleware::from_fn_with_state(metrics, metrics::record))
        .layer(Extension(ProtectedResource(resource)))
}
