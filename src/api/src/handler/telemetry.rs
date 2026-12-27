use std::{collections::BTreeMap, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, Utc};
use mcpbroker_common::{
    config::{ObservabilityConfig, QueryEndpoint, Secrets},
    model::{redaction, url},
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    error::{ApiError, ApiResult},
    ControlPlane,
};

const REQUESTS: &str = "sum(rate(mcp_broker_http_requests_total{virtual_server!=\"\"}[5m]))";
const ERRORS: &str = "sum(rate(mcp_broker_tool_calls_total{outcome=\"error\"}[5m])) / clamp_min(sum(rate(mcp_broker_tool_calls_total[5m])), 1e-9)";
const P95: &str =
    "histogram_quantile(0.95,sum by(le)(rate(mcp_broker_tool_call_duration_seconds_bucket[5m])))";
const P99: &str =
    "histogram_quantile(0.99,sum by(le)(rate(mcp_broker_tool_call_duration_seconds_bucket[5m])))";

fn expression(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "requests" => REQUESTS,
        "requests-total" => {
            "sum(increase(mcp_broker_http_requests_total{virtual_server!=\"\"}[1h]))"
        }
        "errors" => ERRORS,
        "p95" => P95,
        "p99" => P99,
        "queue-depth" => "sum(mcp_broker_relay_queue_depth)",
        "queue-lag" => "sum by(queue)(mcp_broker_relay_queue_lag_bytes)",
        "queue-offset" => "sum by(queue)(mcp_broker_relay_queue_offset_bytes)",
        "top-tools" => "topk(10,sum by(tool)(increase(mcp_broker_named_tool_calls_total[1h])))",
        "backend-calls" => "sum by(outcome)(rate(mcp_broker_backend_calls_total[5m]))",
        "relay" => "sum(rate(mcp_broker_relay_requests_total[5m]))",
        "timeouts" => "sum(rate(mcp_broker_http_timeouts_total{virtual_server!=\"\"}[5m]))",
        "relay-timeouts" => "sum(rate(mcp_broker_relay_timeouts_total[5m]))",
        _ => return None,
    })
}

pub(super) struct Telemetry {
    client: reqwest::Client,
    settings: ObservabilityConfig,
    secrets: Secrets,
}

impl Telemetry {
    pub fn new(settings: ObservabilityConfig, secrets: Secrets) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("HTTP query client");
        Self {
            client,
            settings,
            secrets,
        }
    }

    fn request(&self, config: &QueryEndpoint, path: &str) -> Result<reqwest::RequestBuilder> {
        ensure!(
            !config.endpoint.is_empty(),
            "observability backend is not configured"
        );
        let mut base = url(&config.endpoint)?;
        ensure!(
            base.query().is_none(),
            "query endpoint must not contain query parameters"
        );
        base.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid observability base URL"))?
            .pop_if_empty()
            .extend(path.split('/'));
        let mut builder = self.client.get(base);
        if let Some(token) = self.secrets.resolve_optional(&config.secret_ref)? {
            builder = builder.bearer_auth(token);
        }
        Ok(builder)
    }

    async fn download(request: reqwest::RequestBuilder) -> Result<Vec<u8>> {
        Self::read_body(request.send().await?.error_for_status()?).await
    }

    async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= 8 * 1024 * 1024,
                "observability response exceeds limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn prom(&self, expr: &str, range: Option<(i64, i64)>) -> Result<Value> {
        let mut request = self
            .request(
                &self.settings.prometheus,
                if range.is_some() {
                    "api/v1/query_range"
                } else {
                    "api/v1/query"
                },
            )?
            .query(&[("query", expr), ("limit", "100"), ("timeout", "4s")]);
        if let Some((start, end)) = range {
            let step = ((end - start) / 120).max(10);
            request = request.query(&[("start", start), ("end", end), ("step", step)]);
        }
        let document: Value = serde_json::from_slice(&Self::download(request).await?)?;
        ensure!(document["status"] == "success", "Prometheus query failed");
        Ok(document["data"].clone())
    }

    pub(crate) async fn queue_alert(
        &self,
        store: &mcpbroker_common::storage::VirtualServerStore,
    ) -> Result<()> {
        if let Some(limit) = self.settings.relay_lag_alert_bytes {
            let data = self
                .prom("sum(mcp_broker_relay_queue_lag_bytes)", None)
                .await?;
            if let Some(lag) = sample(&data) {
                store.relay_queue_alert(lag > limit as f64).await?;
            }
        }
        Ok(())
    }
}

fn sample(data: &Value) -> Option<f64> {
    data["result"][0]["value"][1]
        .as_str()?
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn unavailable(_: anyhow::Error) -> ApiError {
    ApiError(
        StatusCode::SERVICE_UNAVAILABLE,
        "observability backend unavailable".into(),
    )
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Range {
    start: Option<i64>,
    end: Option<i64>,
}

impl Range {
    fn bounds(&self) -> ApiResult<(i64, i64)> {
        let end = self.end.unwrap_or_else(|| Utc::now().timestamp());
        let start = self.start.unwrap_or_else(|| end.saturating_sub(3600));
        if !(1..=604800).contains(&end.saturating_sub(start))
            || DateTime::from_timestamp(start, 0).is_none()
            || DateTime::from_timestamp(end, 0).is_none()
        {
            return Err(ApiError::bad(
                "time range must be between one second and seven days",
            ));
        }
        Ok((start, end))
    }
}

pub async fn metrics(
    State(app): State<ControlPlane>,
    Path(metric): Path<String>,
    Query(range): Query<Range>,
) -> ApiResult<Json<Value>> {
    let expr = expression(&metric).ok_or_else(ApiError::missing)?;
    Ok(Json(
        app.telemetry
            .prom(expr, Some(range.bounds()?))
            .await
            .map_err(unavailable)?,
    ))
}

pub async fn dashboard(State(app): State<ControlPlane>) -> ApiResult<Json<Value>> {
    let (servers, running, firing) = app
        .store
        .dashboard_counts()
        .await
        .map_err(ApiError::internal)?;
    let events = app
        .store
        .deployment_events("", "", 6, 0)
        .await
        .map_err(ApiError::internal)?;
    let alerts = app
        .store
        .alerts("firing", 6, 0)
        .await
        .map_err(ApiError::internal)?;
    let (requests, error, p95, queue, tools) = tokio::join!(
        app.telemetry
            .prom(expression("requests-total").unwrap(), None),
        app.telemetry.prom(ERRORS, None),
        app.telemetry.prom(P95, None),
        app.telemetry.prom(expression("queue-depth").unwrap(), None),
        app.telemetry.prom(expression("top-tools").unwrap(), None)
    );
    Ok(Json(
        json!({"servers":servers,"running":running,"firing":firing,"events":events,"alerts":alerts,
        "requests":requests.as_ref().ok().and_then(sample),"error_rate":error.as_ref().ok().and_then(sample),
        "p95":p95.as_ref().ok().and_then(sample),"queue_depth":queue.as_ref().ok().and_then(sample),
        "top_tools":tools.ok(),"metrics_available":requests.is_ok() || error.is_ok() || p95.is_ok()}),
    ))
}

pub async fn external_alerts(State(app): State<ControlPlane>) -> ApiResult<Json<Value>> {
    let request = app
        .telemetry
        .request(&app.telemetry.settings.alertmanager, "api/v2/alerts")
        .map_err(unavailable)?;
    let bytes = Telemetry::download(request).await.map_err(unavailable)?;
    let mut body: Value =
        serde_json::from_slice(&bytes).map_err(|error| unavailable(error.into()))?;
    redaction::redact(&mut body);
    Ok(Json(body))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TraceFilter {
    server: Option<String>,
    tool: Option<String>,
    service: Option<String>,
    operation: Option<String>,
    status: Option<String>,
    min_ms: Option<u64>,
    start: Option<i64>,
    end: Option<i64>,
    limit: Option<u16>,
    trace_id: Option<String>,
}

impl TraceFilter {
    fn params(&self) -> ApiResult<Vec<(String, String)>> {
        let (start, end) = Range {
            start: self.start,
            end: self.end,
        }
        .bounds()?;
        let mut params = vec![
            (
                "query.service_name".into(),
                self.service.clone().unwrap_or_else(|| "mcpbroker".into()),
            ),
            (
                "query.start_time_min".into(),
                DateTime::from_timestamp(start, 0).unwrap().to_rfc3339(),
            ),
            (
                "query.start_time_max".into(),
                DateTime::from_timestamp(end, 0).unwrap().to_rfc3339(),
            ),
            (
                "query.num_traces".into(),
                self.limit.unwrap_or(20).clamp(1, 50).to_string(),
            ),
        ];
        if let Some(duration) = self.min_ms {
            if duration > 604800_000 {
                return Err(ApiError::bad("invalid minimum duration"));
            }
            params.push((
                "query.duration_min".into(),
                format!("{}.{:03}s", duration / 1000, duration % 1000),
            ));
        }
        if let Some(operation) = &self.operation {
            params.push(("query.operation_name".into(), operation.clone()));
        }
        let attrs: BTreeMap<_, _> = [
            ("mcp.server", &self.server),
            ("mcp.tool", &self.tool),
            ("mcp.outcome", &self.status),
        ]
        .into_iter()
        .filter_map(|(key, value)| value.as_ref().map(|value| (key, value)))
        .collect();
        if !attrs.is_empty() {
            params.push((
                "query.attributes".into(),
                serde_json::to_string(&attrs).map_err(ApiError::bad)?,
            ));
        }
        if params.iter().any(|(_, value)| value.len() > 1024) {
            return Err(ApiError::bad("trace filter is too long"));
        }
        Ok(params)
    }
}

pub async fn traces(
    State(app): State<ControlPlane>,
    Query(filter): Query<TraceFilter>,
) -> ApiResult<Json<Value>> {
    if let Some(id) = filter.trace_id.as_deref() {
        return trace(State(app), Path(id.into())).await;
    }
    let client = &app.telemetry;
    let request = client
        .request(&client.settings.jaeger, "api/v3/traces")
        .map_err(unavailable)?
        .query(&filter.params()?);
    let response = request
        .send()
        .await
        .map_err(|error| unavailable(error.into()))?;
    let status = response.status();
    let body = Telemetry::read_body(response).await.map_err(unavailable)?;
    Ok(Json(json!(
        read_trace_search(status, &body).map_err(unavailable)?
    )))
}

pub async fn trace(
    State(app): State<ControlPlane>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ApiError::bad("trace ID must be 32 hexadecimal characters"));
    }
    let client = &app.telemetry;
    let request = client
        .request(&client.settings.jaeger, &format!("api/v3/traces/{id}"))
        .map_err(unavailable)?;
    Ok(Json(json!(read_traces(
        &Telemetry::download(request).await.map_err(unavailable)?
    )
    .map_err(unavailable)?)))
}

fn read_trace_search(status: StatusCode, bytes: &[u8]) -> Result<Vec<Value>> {
    if status == StatusCode::NOT_FOUND {
        let message: Value = serde_json::from_slice(bytes)?;
        if message["error"]["message"] == "No traces found" {
            return Ok(Vec::new());
        }
    }
    ensure!(status.is_success(), "Jaeger search failed with {status}");
    read_traces(bytes)
}

fn read_traces(bytes: &[u8]) -> Result<Vec<Value>> {
    let mut traces: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for doc in serde_json::Deserializer::from_slice(bytes).into_iter::<Value>() {
        let document = doc?;
        ensure!(
            document.get("error").is_none(),
            "Jaeger query returned an error"
        );
        let trace = document.get("result").unwrap_or(&document);
        for resource in trace["resourceSpans"].as_array().into_iter().flatten() {
            let service = resource["resource"]["attributes"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|value| value["key"] == "service.name")
                .and_then(|value| value["value"]["stringValue"].as_str())
                .unwrap_or("unknown service");
            for scope in resource["scopeSpans"].as_array().into_iter().flatten() {
                for span in scope["spans"].as_array().into_iter().flatten() {
                    let id = span["traceId"].as_str().context("span has no trace ID")?;
                    let mut clean = span.clone();
                    for field in ["attributes", "events"] {
                        redact_attributes(&mut clean[field]);
                    }
                    clean["service"] = json!(service);
                    traces.entry(id.into()).or_default().push(clean);
                }
            }
        }
    }
    Ok(traces
        .into_iter()
        .map(|(id, mut spans)| {
            spans.sort_by_key(|span| {
                span["startTimeUnixNano"]
                    .as_str()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0)
            });
            json!({"trace_id":id,"spans":spans})
        })
        .collect())
}

fn redact_attributes(value: &mut Value) {
    if let Some(items) = value.as_array_mut() {
        for item in items {
            if let Some(key) = item["key"].as_str() {
                let mut field = json!({(key): item["value"]});
                redaction::redact(&mut field);
                if field[key].is_string() {
                    item["value"] = json!({"stringValue":"[redacted]"});
                }
            }
            if let Some(attributes) = item.get_mut("attributes") {
                redact_attributes(attributes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, routing::get, Json, Router};

    #[tokio::test]
    async fn configured_query_clients_send_bounded_prometheus_and_jaeger_requests() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/monitor", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let router = Router::new()
                .route("/monitor/api/v1/query_range",get(|Query(query): Query<BTreeMap<String,String>>| async move {
                    assert_eq!(query["query"],P95);
                    assert_eq!(query["start"],"0");
                    assert_eq!(query["step"],"10");
                    Json(json!({"status":"success","data":{"resultType":"matrix","result":[]}}))
                }))
                .route("/monitor/api/v3/traces",get(|Query(query): Query<BTreeMap<String,String>>| async move {
                    let attributes: Value = serde_json::from_str(&query["query.attributes"]).unwrap();
                    assert_eq!(query["query.service_name"],"mcpbroker");
                    assert!(query.contains_key("query.start_time_min"));
                    assert!(query.contains_key("query.start_time_max"));
                    assert_eq!(query["query.duration_min"],"0.200s");
                    assert_eq!(attributes["mcp.tool"],"select");
                    assert_eq!(attributes["mcp.outcome"],"success");
                    Json(json!({"result":{"resourceSpans":[{"resource":{"attributes":[{"key":"service.name",
                        "value":{"stringValue":"mcpbroker"}}]},"scopeSpans":[{"spans":[{"traceId":"trace-id","spanId":"span-id",
                        "attributes":[{"key":"authorization","value":{"stringValue":"fixture-token"}}]}]}]}]}}))
                }));
            axum::serve(listener, router).await.unwrap();
        });
        let config = QueryEndpoint {
            endpoint,
            secret_ref: String::new(),
        };
        let telemetry = Telemetry::new(
            ObservabilityConfig {
                prometheus: config.clone(),
                jaeger: config,
                ..Default::default()
            },
            Secrets::default(),
        );
        assert_eq!(
            telemetry.prom(P95, Some((0, 600))).await.unwrap()["resultType"],
            "matrix"
        );
        let params = TraceFilter {
            tool: Some("select".into()),
            status: Some("success".into()),
            min_ms: Some(200),
            ..Default::default()
        }
        .params()
        .unwrap_or_else(|_| panic!("trace query should be valid"));
        let query = telemetry
            .request(&telemetry.settings.jaeger, "api/v3/traces")
            .unwrap()
            .query(&params);
        let response = query.send().await.unwrap();
        let status = response.status();
        let result =
            read_trace_search(status, &Telemetry::read_body(response).await.unwrap()).unwrap();
        assert_eq!(result[0]["spans"][0]["service"], "mcpbroker");
        assert!(!result[0].to_string().contains("fixture-token"));
        server.abort();
    }

    #[test]
    fn jaeger_no_traces_is_an_empty_search_result() {
        assert!(read_trace_search(
            StatusCode::NOT_FOUND,
            br#"{"error":{"message":"No traces found"}}"#
        )
        .unwrap()
        .is_empty());
        assert!(read_trace_search(StatusCode::NOT_FOUND, b"404 page not found").is_err());
    }
}
