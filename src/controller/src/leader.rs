use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use k8s_openapi::api::coordination::v1::{Lease, LeaseSpec};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::MicroTime;
use kube::{
    api::{ObjectMeta, PostParams},
    Api, Client,
};
use mcpbroker_common::config::ControllerConfig;

const NAME: &str = "mcpbroker-controller";

pub(super) struct Election {
    leases: Api<Lease>,
    holder: String,
    duration: i32,
}

impl Election {
    pub(super) fn new(client: Client, config: &ControllerConfig) -> Result<Self> {
        let holder = format!(
            "{}-{}-{}",
            std::env::var("HOSTNAME").unwrap_or_else(|_| "controller".into()),
            std::process::id(),
            Utc::now().timestamp_micros()
        );
        Ok(Self {
            leases: Api::namespaced(client, &config.namespace),
            holder,
            duration: config
                .leader_election
                .lease_duration
                .as_secs()
                .try_into()
                .context("controller lease_duration exceeds the Kubernetes integer range")?,
        })
    }

    pub(super) async fn renew(&self) -> Result<bool> {
        let now = Utc::now();
        let spec = LeaseSpec {
            holder_identity: Some(self.holder.clone()),
            lease_duration_seconds: Some(self.duration),
            acquire_time: Some(MicroTime(now)),
            renew_time: Some(MicroTime(now)),
            lease_transitions: Some(0),
        };
        let params = PostParams::default();
        let result = match self.leases.get_opt(NAME).await? {
            None => {
                self.leases
                    .create(
                        &params,
                        &Lease {
                            metadata: ObjectMeta {
                                name: Some(NAME.into()),
                                ..ObjectMeta::default()
                            },
                            spec: Some(spec),
                        },
                    )
                    .await
            }
            Some(mut lease) => {
                if let Some(previous) = lease.spec.as_ref() {
                    let held = previous.holder_identity.as_deref() == Some(&self.holder);
                    let expiration = previous.renew_time.as_ref().and_then(|time| {
                        time.0.checked_add_signed(chrono::Duration::seconds(
                            previous
                                .lease_duration_seconds
                                .unwrap_or_default()
                                .max(0)
                                .into(),
                        ))
                    });
                    if !held && expiration.is_some_and(|expiration| expiration > now) {
                        return Ok(false);
                    }
                    lease.spec = Some(LeaseSpec {
                        acquire_time: if held {
                            previous.acquire_time.clone()
                        } else {
                            spec.acquire_time
                        },
                        lease_transitions: Some(
                            previous
                                .lease_transitions
                                .unwrap_or_default()
                                .saturating_add(i32::from(!held)),
                        ),
                        ..spec
                    });
                } else {
                    lease.spec = Some(spec);
                }
                self.leases.replace(NAME, &params, &lease).await
            }
        };
        match result {
            Ok(_) => Ok(true),
            Err(kube::Error::Api(error)) if error.code == 409 => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn maintain(&self, tick: Duration) {
        loop {
            tokio::time::sleep(tick).await;
            match tokio::time::timeout(tick, self.renew()).await {
                Ok(Ok(true)) => (),
                result => {
                    tracing::warn!(?result, "controller lost its reconciliation lease");
                    return;
                }
            }
        }
    }
}
