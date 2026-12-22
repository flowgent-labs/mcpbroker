use anyhow::{ensure, Result};
use opentelemetry::{global, trace::TracerProvider as _, KeyValue};
use opentelemetry_otlp::{WithExportConfig, WithTonicConfig};
use opentelemetry_sdk::{
    propagation::TraceContextPropagator,
    trace::{Sampler, SdkTracerProvider},
    Resource,
};
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use crate::config::{LoggingConfig, LoggingMode, OtelConfig, OtelProtocol};

pub struct Telemetry(Option<SdkTracerProvider>);

impl Drop for Telemetry {
    fn drop(&mut self) {
        if let Some(provider) = self.0.take() {
            let _ = provider.shutdown();
        }
    }
}

pub fn init(config: &LoggingConfig, otel: &OtelConfig, service: &str) -> Result<Telemetry> {
    global::set_text_map_propagator(TraceContextPropagator::new());
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&config.level));
    let provider = otel
        .enabled
        .then(|| tracer_provider(otel, service))
        .transpose()?;
    let tracing = provider
        .as_ref()
        .map(|provider| tracing_opentelemetry::layer().with_tracer(provider.tracer("mcp-broker")));
    let registry = tracing_subscriber::registry().with(tracing).with(filter);
    match config.mode {
        LoggingMode::Human => registry.with(fmt::layer()).try_init()?,
        LoggingMode::Json => registry.with(fmt::layer().json()).try_init()?,
    }
    Ok(Telemetry(provider))
}

fn tracer_provider(config: &OtelConfig, service: &str) -> Result<SdkTracerProvider> {
    ensure!(
        (0.0..=1.0).contains(&config.sample_rate),
        "invalid mgmt.otel.sample_rate"
    );
    ensure!(
        !config.endpoint.is_empty() && !config.timeout.is_zero(),
        "OTLP requires an endpoint and timeout"
    );
    let exporter = match config.protocol {
        OtelProtocol::Grpc => {
            let builder = opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .with_endpoint(&config.endpoint)
                .with_timeout(config.timeout);
            if config.endpoint.starts_with("https://") {
                builder
                    .with_tls_config(tonic::transport::ClientTlsConfig::new().with_native_roots())
                    .build()?
            } else {
                builder.build()?
            }
        }
    };
    let resource = Resource::builder()
        .with_service_name(service.to_owned())
        .with_attributes([KeyValue::new("service.version", env!("CARGO_PKG_VERSION"))])
        .build();
    Ok(SdkTracerProvider::builder()
        .with_resource(resource)
        .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
            config.sample_rate,
        ))))
        .with_batch_exporter(exporter)
        .build())
}
