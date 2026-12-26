use std::{
    fmt::Write as _,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::Duration,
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

const TOOL_BUCKETS: [f64; 12] = [
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 30.0,
];

#[derive(Default)]
pub struct Metrics {
    requests: AtomicU64,
    errors: AtomicU64,
    in_flight: AtomicU64,
    tool_calls: Mutex<ToolCalls>,
}

#[derive(Default)]
struct ToolCalls {
    successes: u64,
    errors: u64,
    buckets: [u64; TOOL_BUCKETS.len()],
    seconds: f64,
}

impl Metrics {
    pub fn record_tool_call(&self, elapsed: Duration, succeeded: bool) {
        let mut calls = self.tool_calls.lock().expect("tool metrics lock");
        if succeeded {
            calls.successes += 1;
        } else {
            calls.errors += 1;
        }
        let seconds = elapsed.as_secs_f64();
        let bucket = TOOL_BUCKETS.partition_point(|bound| *bound < seconds);
        if let Some(count) = calls.buckets.get_mut(bucket) {
            *count += 1;
        }
        calls.seconds += seconds;
    }

    fn exposition(&self) -> String {
        let mut body = format!(
            "# TYPE mcp_broker_http_requests_total counter\nmcp_broker_http_requests_total {}\n# TYPE mcp_broker_http_errors_total counter\nmcp_broker_http_errors_total {}\n# TYPE mcp_broker_http_in_flight gauge\nmcp_broker_http_in_flight {}\n",
            self.requests.load(Relaxed), self.errors.load(Relaxed), self.in_flight.load(Relaxed),
        );
        if let Some((cpu, rss)) = super::process::statistics() {
            let _ = writeln!(
                body,
                "# TYPE process_cpu_seconds_total counter\nprocess_cpu_seconds_total {cpu}\n# TYPE process_resident_memory_bytes gauge\nprocess_resident_memory_bytes {rss}"
            );
        }
        let calls = self.tool_calls.lock().expect("tool metrics lock");
        let total = calls.successes + calls.errors;
        let _ = writeln!(
            body,
            "# TYPE mcp_broker_tool_calls_total counter\nmcp_broker_tool_calls_total{{outcome=\"success\"}} {}\nmcp_broker_tool_calls_total{{outcome=\"error\"}} {}\n# TYPE mcp_broker_tool_call_duration_seconds histogram",
            calls.successes, calls.errors
        );
        let mut cumulative = 0;
        for (upper, count) in TOOL_BUCKETS.iter().zip(calls.buckets) {
            cumulative += count;
            let _ = writeln!(
                body,
                "mcp_broker_tool_call_duration_seconds_bucket{{le=\"{upper}\"}} {cumulative}"
            );
        }
        let _ = writeln!(
            body,
            "mcp_broker_tool_call_duration_seconds_bucket{{le=\"+Inf\"}} {total}\nmcp_broker_tool_call_duration_seconds_sum {}\nmcp_broker_tool_call_duration_seconds_count {total}",
            calls.seconds
        );
        body
    }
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
        router = router.route(
            &route,
            get(move || async move {
                (
                    [(
                        header::CONTENT_TYPE,
                        "text/plain; version=0.0.4; charset=utf-8",
                    )],
                    metrics.exposition(),
                )
                    .into_response()
            }),
        );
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
