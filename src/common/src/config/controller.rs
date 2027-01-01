use std::{net::SocketAddr, time::Duration};

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControllerConfig {
    pub namespace: String,
    pub watch_namespaces: Vec<String>,
    pub reconcile: ReconcileConfig,
    pub leader_election: LeaderElectionConfig,
    pub health: ControllerHealth,
    pub api_url: String,
    pub secret_ref: String,
    pub authguard_workload_identity: bool,
    pub api_required_scope: Option<String>,
    pub request_timeout_seconds: u64,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            namespace: "mcpbroker-server".into(),
            watch_namespaces: Vec::new(),
            reconcile: ReconcileConfig::default(),
            leader_election: LeaderElectionConfig::default(),
            health: ControllerHealth::default(),
            api_url: "http://127.0.0.1:8081".into(),
            secret_ref: String::new(),
            authguard_workload_identity: false,
            api_required_scope: None,
            request_timeout_seconds: 90,
        }
    }
}

impl ControllerConfig {
    pub(super) fn validate(&self) -> Result<()> {
        crate::model::validate_name(&self.namespace)?;
        let mut watched = std::collections::BTreeSet::new();
        for namespace in &self.watch_namespaces {
            crate::model::validate_name(namespace)?;
            ensure!(
                watched.insert(namespace),
                "controller.watch_namespaces contains a duplicate"
            );
        }
        ensure!(
            self.reconcile.max_concurrent_reconciles > 0
                && self.reconcile.startup_timeout_seconds > 0
                && !self.reconcile.resync_interval.is_zero()
                && !self.reconcile.retry_backoff.is_zero(),
            "controller reconcile limits and intervals must be positive"
        );
        ensure!(
            self.leader_election.lease_duration >= Duration::from_secs(3),
            "controller.lease_duration must be at least 3s"
        );
        ensure!(
            self.health.liveness_path != self.health.readiness_path
                && [&self.health.liveness_path, &self.health.readiness_path]
                    .iter()
                    .all(|path| path.starts_with('/') && !path.contains(['{', '}', '?', '#'])),
            "controller health paths must be distinct literal paths"
        );
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReconcileConfig {
    #[serde(with = "humantime_serde")]
    pub resync_interval: Duration,
    pub max_concurrent_reconciles: u16,
    #[serde(with = "humantime_serde")]
    pub retry_backoff: Duration,
    pub startup_timeout_seconds: u64,
}

impl Default for ReconcileConfig {
    fn default() -> Self {
        Self {
            resync_interval: Duration::from_secs(300),
            max_concurrent_reconciles: 8,
            retry_backoff: Duration::from_secs(5),
            startup_timeout_seconds: 30,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LeaderElectionConfig {
    pub enabled: bool,
    #[serde(with = "humantime_serde")]
    pub lease_duration: Duration,
}

impl Default for LeaderElectionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            lease_duration: Duration::from_secs(15),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControllerHealth {
    pub bind: SocketAddr,
    pub liveness_path: String,
    pub readiness_path: String,
}

impl Default for ControllerHealth {
    fn default() -> Self {
        Self {
            bind: ([127, 0, 0, 1], 8082).into(),
            liveness_path: "/healthz".into(),
            readiness_path: "/readyz".into(),
        }
    }
}
