use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc,
    },
};

use anyhow::{ensure, Result};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use opentelemetry::{global, propagation::Extractor};
use tracing::Instrument as _;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

use crate::{config::MgmtConfig, storage::VirtualServerStore, utils::shutdown::shutdown};

#[derive(Default)]
pub struct Metrics {
    requests: AtomicU64,
    errors: AtomicU64,
    in_flight: AtomicU64,
}

struct InFlight<'a>(&'a AtomicU64);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

struct Headers<'a>(&'a axum::http::HeaderMap);

impl Extractor for Headers<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.to_str().ok()
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(axum::http::HeaderName::as_str).collect()
    }
}

pub async fn record(State(metrics): State<Arc<Metrics>>, request: Request, next: Next) -> Response {
    metrics.requests.fetch_add(1, Relaxed);
    metrics.in_flight.fetch_add(1, Relaxed);
    let _guard = InFlight(&metrics.in_flight);
    let span = tracing::info_span!(
        "http.server.request",
        otel.kind = "server",
        http.request.method = %request.method(),
        url.path = %request.uri().path(),
        client.address = ?request.extensions().get::<IpAddr>(),
        http.response.status_code = tracing::field::Empty,
    );
    let parent = global::get_text_map_propagator(|propagator| {
        propagator.extract(&Headers(request.headers()))
    });
    let _ = span.set_parent(parent);
    let response = next.run(request).instrument(span.clone()).await;
    span.record("http.response.status_code", response.status().as_u16());
    if response.status().is_server_error() {
        metrics.errors.fetch_add(1, Relaxed);
    }
    response
}

pub async fn start(
    config: &MgmtConfig,
    metrics: Arc<Metrics>,
    database: Option<VirtualServerStore>,
) -> anyhow::Result<Option<tokio::task::JoinHandle<std::io::Result<()>>>> {
    if !config.enabled {
        return Ok(None);
    }
    let liveness = path(&config.context_path, &config.health.liveness_path)?;
    let readiness = path(&config.context_path, &config.health.readiness_path)?;
    ensure!(
        liveness != readiness,
        "management health routes must be distinct"
    );
    let mut router = Router::new()
        .route(&liveness, get(|| async { "ok" }))
        .route(
            &readiness,
            get(move || async move {
                if let Some(store) = database {
                    if let Err(error) = store.ping().await {
                        tracing::warn!(%error, "database readiness probe failed");
                        return (StatusCode::SERVICE_UNAVAILABLE, "not ready");
                    }
                }
                (StatusCode::OK, "ready")
            }),
        );
    if config.metrics.enabled {
        let route = path(&config.context_path, &config.metrics.path)?;
        ensure!(
            route != liveness && route != readiness,
            "management metrics and health routes must be distinct"
        );
        router = router.route(&route, get(move || async move {
            let body = format!(
                "# TYPE mcp_broker_http_requests_total counter\nmcp_broker_http_requests_total {}\n# TYPE mcp_broker_http_errors_total counter\nmcp_broker_http_errors_total {}\n# TYPE mcp_broker_http_in_flight gauge\nmcp_broker_http_in_flight {}\n",
                metrics.requests.load(Relaxed), metrics.errors.load(Relaxed), metrics.in_flight.load(Relaxed),
            );
            ([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], body).into_response()
        }));
    }
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(config.host, config.port)).await?;
    Ok(Some(tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown())
            .await
    })))
}

fn path(context: &str, route: &str) -> Result<String> {
    ensure!(
        [context, route].iter().all(|path| {
            path.starts_with('/')
                && !path.contains(['{', '}', '?', '#', '*'])
                && !path.contains("//")
        }),
        "invalid management route"
    );
    Ok(format!("{}{route}", context.trim_end_matches('/')))
}
