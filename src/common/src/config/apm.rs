use std::{net::IpAddr, time::Duration};

use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MgmtConfig {
    pub enabled: bool,
    pub host: IpAddr,
    pub port: u16,
    pub context_path: String,
    pub health: HealthConfig,
    pub metrics: MetricsConfig,
    pub otel: OtelConfig,
    #[serde(skip_serializing_if = "ObservabilityConfig::is_default")]
    pub observability: ObservabilityConfig,
}

impl Default for MgmtConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: IpAddr::from([127, 0, 0, 1]),
            port: 9090,
            context_path: "/".into(),
            health: HealthConfig::default(),
            metrics: MetricsConfig::default(),
            otel: OtelConfig::default(),
            observability: ObservabilityConfig::default(),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ObservabilityConfig {
    pub prometheus: QueryEndpoint,
    pub jaeger: QueryEndpoint,
    pub alertmanager: QueryEndpoint,
    pub relay_lag_alert_bytes: Option<u64>,
}

impl ObservabilityConfig {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct QueryEndpoint {
    pub endpoint: String,
    pub secret_ref: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealthConfig {
    pub liveness_path: String,
    pub readiness_path: String,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            liveness_path: "/healthz".into(),
            readiness_path: "/readyz".into(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetricsConfig {
    pub enabled: bool,
    pub path: String,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            path: "/metrics".into(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OtelConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub protocol: OtelProtocol,
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    pub sample_rate: f64,
}

impl Default for OtelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: "https://otel-collector.observability.svc:4317".into(),
            protocol: OtelProtocol::Grpc,
            timeout: Duration::from_secs(5),
            sample_rate: 1.0,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum OtelProtocol {
    #[serde(rename = "grpc")]
    Grpc,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    pub mode: LoggingMode,
    pub level: String,
    #[serde(skip_serializing_if = "zero")]
    pub mcp_debug_max_bytes: usize,
}

fn zero(value: &usize) -> bool {
    *value == 0
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            mode: LoggingMode::Human,
            level: "info".into(),
            mcp_debug_max_bytes: 0,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum LoggingMode {
    Human,
    Json,
}
