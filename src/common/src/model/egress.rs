use std::{collections::BTreeMap, time::Duration};

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpMiddleware {
    pub http_client_pool: BTreeMap<String, PoolPolicy>,
    pub retry: BTreeMap<String, RetryPolicy>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct PoolPolicy {
    pub max_idle_conns: usize,
    pub max_idle_conns_per_host: usize,
    pub max_conns_per_host: usize,
    #[serde(with = "humantime_serde")]
    pub idle_conn_timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub dial_timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub keep_alive: Duration,
    #[serde(with = "humantime_serde")]
    pub tls_handshake_timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub response_header_timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub request_timeout: Duration,
    pub force_http2: bool,
}

impl Default for PoolPolicy {
    fn default() -> Self {
        Self {
            max_idle_conns: 32,
            max_idle_conns_per_host: 32,
            max_conns_per_host: 32,
            idle_conn_timeout: Duration::from_secs(90),
            dial_timeout: Duration::from_secs(10),
            keep_alive: Duration::from_secs(30),
            tls_handshake_timeout: Duration::from_secs(10),
            response_header_timeout: Duration::from_secs(30),
            request_timeout: Duration::ZERO,

            force_http2: true,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RetryPolicy {
    pub max_retries: u32,
    #[serde(with = "humantime_serde")]
    pub initial_backoff: Duration,
    #[serde(with = "humantime_serde")]
    pub max_backoff: Duration,
    pub multiplier: f64,
    pub jitter: f64,
    #[serde(with = "humantime_serde")]
    pub max_elapsed_time: Duration,
    pub methods: Vec<String>,
    pub retry_on: RetryOn,
    pub respect_retry_after: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RetryOn {
    pub network_errors: bool,
    pub status_codes: Vec<u16>,
}

impl Default for RetryOn {
    fn default() -> Self {
        Self {
            network_errors: true,
            status_codes: vec![429, 502, 503, 504],
        }
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 0,
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(1),
            multiplier: 2.0,
            jitter: 0.2,
            max_elapsed_time: Duration::from_secs(5),
            methods: ["GET", "HEAD", "OPTIONS", "PUT", "DELETE"]
                .map(str::to_owned)
                .to_vec(),
            retry_on: RetryOn::default(),
            respect_retry_after: true,
        }
    }
}

impl HttpMiddleware {
    pub fn validate(&self) -> Result<()> {
        for (name, pool) in &self.http_client_pool {
            ensure!(
                !name.is_empty() && name != "default",
                "invalid HTTP pool name"
            );
            ensure!(
                pool.max_conns_per_host > 0
                    && pool.max_conns_per_host <= tokio::sync::Semaphore::MAX_PERMITS,
                "invalid max_conns_per_host in HTTP pool {name}"
            );
            ensure!(
                pool.max_idle_conns > 0 && pool.max_idle_conns_per_host > 0,
                "invalid idle connection limit in HTTP pool {name}"
            );
        }
        for (name, retry) in &self.retry {
            ensure!(
                !name.is_empty() && name != "default",
                "invalid HTTP retry name"
            );
            ensure!(
                !retry.initial_backoff.is_zero()
                    && retry.initial_backoff <= retry.max_backoff
                    && !retry.max_elapsed_time.is_zero()
                    && retry.multiplier.is_finite()
                    && retry.multiplier >= 1.0
                    && (0.0..=1.0).contains(&retry.jitter),
                "invalid backoff in HTTP retry policy {name}"
            );
            ensure!(
                retry
                    .retry_on
                    .status_codes
                    .iter()
                    .all(|code| (100..=599).contains(code)),
                "invalid status code in HTTP retry policy {name}"
            );
        }
        Ok(())
    }
}
