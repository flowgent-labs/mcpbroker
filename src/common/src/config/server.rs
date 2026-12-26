use std::{net::SocketAddr, time::Duration};

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub api: HttpRoleConfig,
    pub broker: HttpRoleConfig,
    pub tls: TlsConfig,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpRoleConfig {
    pub bind: SocketAddr,
    pub max_message_bytes: usize,
    pub response_max_message_bytes: usize,
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub write_timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub idle_timeout: Duration,
    pub trusted_proxies: Vec<super::TrustedProxy>,
    pub worker_threads: usize,
    pub max_in_flight_requests: usize,
    #[serde(with = "humantime_serde")]
    pub shutdown_timeout: Duration,
}

impl Default for HttpRoleConfig {
    fn default() -> Self {
        Self {
            bind: ([127, 0, 0, 1], 8081).into(),
            max_message_bytes: 8 * 1024 * 1024,
            response_max_message_bytes: 8 * 1024 * 1024,
            timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(60),
            idle_timeout: Duration::from_secs(120),
            trusted_proxies: Vec::new(),
            worker_threads: 2,
            max_in_flight_requests: 64,
            shutdown_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    pub certificate_base64: String,
    pub secret_ref: String,
}

impl TlsConfig {
    pub fn enabled(&self) -> bool {
        !self.certificate_base64.is_empty() || !self.secret_ref.is_empty()
    }
}
