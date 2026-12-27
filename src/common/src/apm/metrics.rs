use std::{
    collections::BTreeMap,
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
    timeouts: AtomicU64,
    in_flight: AtomicU64,
    tool_calls: Mutex<ToolCalls>,
    named_calls: Mutex<BTreeMap<String, u64>>,
    backend_success: AtomicU64,
    backend_error: AtomicU64,
    relay_timeouts: AtomicU64,
    relay_requests: AtomicU64,
    queues: Mutex<BTreeMap<(String, &'static str), QueueSample>>,
}

#[derive(Clone, Copy, Default)]
pub struct QueueSample {
    pub offset: u64,
    pub lag: u64,
    pub depth: u64,
}

#[derive(Default)]
struct ToolCalls {
    successes: u64,
    errors: u64,
    buckets: [u64; TOOL_BUCKETS.len()],
    seconds: f64,
}

impl Metrics {
    pub fn named_tool(&self, name: &str) {
        let mut tools = self.named_calls.lock().expect("named tool metrics lock");
        if tools.len() < 512 || tools.contains_key(name) {
            *tools.entry(name.into()).or_default() += 1;
        }
    }

    pub fn backend_call(&self, success: bool) {
        let count = if success {
            &self.backend_success
        } else {
            &self.backend_error
        };
        count.fetch_add(1, Relaxed);
    }

    pub fn relay_timeout(&self) {
        self.relay_timeouts.fetch_add(1, Relaxed);
    }

    pub fn relay_request(&self) {
        self.relay_requests.fetch_add(1, Relaxed);
    }

    pub fn queue(&self, mailbox: String, direction: &'static str, sample: QueueSample) {
        self.queues
            .lock()
            .expect("queue metrics lock")
            .insert((mailbox, direction), sample);
    }

    pub fn remove_queue(&self, mailbox: &str, direction: &'static str) {
        self.queues
            .lock()
            .expect("queue metrics lock")
            .remove(&(mailbox.into(), direction));
    }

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
        drop(calls);
        let _ = writeln!(body, "# TYPE mcp_broker_named_tool_calls_total counter");
        for (name, count) in self
            .named_calls
            .lock()
            .expect("named tool metrics lock")
            .iter()
        {
            let name = name
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            let _ = writeln!(
                body,
                "mcp_broker_named_tool_calls_total{{tool=\"{name}\"}} {count}"
            );
        }
        let _ = writeln!(body, "# TYPE mcp_broker_backend_calls_total counter\nmcp_broker_backend_calls_total{{outcome=\"success\"}} {}\nmcp_broker_backend_calls_total{{outcome=\"error\"}} {}\n# TYPE mcp_broker_relay_timeouts_total counter\nmcp_broker_relay_timeouts_total {}",
            self.backend_success.load(Relaxed),self.backend_error.load(Relaxed),self.relay_timeouts.load(Relaxed));
        let _ = writeln!(body,"# TYPE mcp_broker_relay_requests_total counter\nmcp_broker_relay_requests_total {}\n# TYPE mcp_broker_http_timeouts_total counter\nmcp_broker_http_timeouts_total {}",
            self.relay_requests.load(Relaxed),self.timeouts.load(Relaxed));
        let mut queues = BTreeMap::<_, QueueSample>::new();
        for ((_, direction), sample) in self.queues.lock().expect("queue metrics lock").iter() {
            let entry = queues.entry(*direction).or_default();
            entry.offset = entry.offset.saturating_add(sample.offset);
            entry.lag = entry.lag.saturating_add(sample.lag);
            entry.depth = entry.depth.saturating_add(sample.depth);
        }
        for (metric, read) in [
            (
                "mcp_broker_relay_queue_depth",
                (|sample: &QueueSample| sample.depth) as fn(&QueueSample) -> u64,
            ),
            (
                "mcp_broker_relay_queue_offset_bytes",
                |sample: &QueueSample| sample.offset,
            ),
            (
                "mcp_broker_relay_queue_lag_bytes",
                |sample: &QueueSample| sample.lag,
            ),
        ] {
            let _ = writeln!(body, "# TYPE {metric} gauge");
            for (direction, sample) in &queues {
                let _ = writeln!(body, "{metric}{{queue=\"{direction}\"}} {}", read(sample));
            }
        }
        body
    }
}

struct InFlight<'a>(&'a AtomicU64);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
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
        trace_id = tracing::field::Empty,
        span_id = tracing::field::Empty,
    );
    let _ = span.set_parent(super::trace::extract(request.headers()));
    super::trace::record_ids(&span);
    let response = next.run(request).instrument(span.clone()).await;
    span.record("http.response.status_code", response.status().as_u16());
    if response.status().is_server_error() {
        metrics.errors.fetch_add(1, Relaxed);
    }
    if matches!(
        response.status(),
        StatusCode::GATEWAY_TIMEOUT | StatusCode::REQUEST_TIMEOUT
    ) {
        metrics.timeouts.fetch_add(1, Relaxed);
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
