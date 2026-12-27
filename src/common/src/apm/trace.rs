use axum::http::{HeaderMap, HeaderName, HeaderValue};
use opentelemetry::{
    global,
    propagation::{Extractor, Injector},
    trace::TraceContextExt,
    Context,
};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

struct Headers<'a>(&'a HeaderMap);

impl Extractor for Headers<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.to_str().ok()
    }
    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(HeaderName::as_str).collect()
    }
}

struct Outgoing<'a>(&'a mut HeaderMap);

impl Injector for Outgoing<'_> {
    fn set(&mut self, key: &str, value: String) {
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(key), HeaderValue::try_from(value)) {
            self.0.insert(name, value);
        }
    }
}

pub fn extract(headers: &HeaderMap) -> Context {
    global::get_text_map_propagator(|propagator| propagator.extract(&Headers(headers)))
}

pub fn parent(span: &tracing::Span, headers: &HeaderMap) {
    let _ = span.set_parent(extract(headers));
    record_ids(span);
}

pub fn headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    let context = tracing::Span::current().context();
    global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&context, &mut Outgoing(&mut headers))
    });
    headers
}

pub fn record_ids(span: &tracing::Span) {
    let context = span.context();
    let active = context.span();
    let id = active.span_context();
    if id.is_valid() {
        span.record("trace_id", tracing::field::display(id.trace_id()));
        span.record("span_id", tracing::field::display(id.span_id()));
    }
}

pub fn outcome(span: &tracing::Span, success: bool) {
    span.record("mcp.outcome", if success { "success" } else { "error" });
    if !success {
        span.record("otel.status_code", "ERROR");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry_sdk::propagation::TraceContextPropagator;

    #[test]
    fn file_carrier_preserves_the_remote_parent_and_is_stripped_after_delivery() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "traceparent",
            HeaderValue::from_static("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
        );
        headers.insert("authorization", HeaderValue::from_static("private"));
        let mut rpc = crate::model::rpc::JsonRpcRequest::new(None, "ping", serde_json::Value::Null);
        rpc.set_relay_trace(&headers);
        let wire = serde_json::to_vec(&rpc).unwrap();
        let mut delivered = crate::model::rpc::JsonRpcRequest::parse(&wire).unwrap();
        let delivered_headers = delivered.take_relay_trace();
        assert!(!delivered_headers.contains_key("authorization"));
        assert!(!serde_json::to_string(&delivered)
            .unwrap()
            .contains("traceparent"));
        use opentelemetry::propagation::TextMapPropagator;
        let context = TraceContextPropagator::new().extract(&Headers(&delivered_headers));
        let span = context.span();
        assert!(span.span_context().is_remote());
        assert_eq!(
            span.span_context().span_id().to_string(),
            "00f067aa0ba902b7"
        );
    }
}
