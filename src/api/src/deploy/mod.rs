mod docker;
mod host;
mod kubernetes;

pub use docker::DockerBrokerDeployer;
pub use host::HostBrokerDeployer;
pub use kubernetes::EnvoyKubernetesBrokerDeployer;

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{ensure, Result};
use async_trait::async_trait;

use mcp_broker_common::{
    config::{BrokerConfig, Config, InstanceConfig, MgmtConfig},
    model::{DeploymentMode, Manifest},
};

#[async_trait]
pub trait BrokerDeployer: Send + Sync {
    async fn start(&self, manifest: &Manifest, config: &Config) -> Result<String>;
    async fn stop(&self, name: &str, config: &Config) -> Result<()>;
}

#[derive(Default)]
pub struct Deployers {
    host: HostBrokerDeployer,
    docker: DockerBrokerDeployer,
    kubernetes: EnvoyKubernetesBrokerDeployer,
}

impl Deployers {
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn select(&self, mode: DeploymentMode) -> &dyn BrokerDeployer {
        match mode {
            DeploymentMode::Host => &self.host,
            DeploymentMode::Docker => &self.docker,
            DeploymentMode::K8sEnvoy => &self.kubernetes,
        }
    }
}

pub fn workload_name(name: &str) -> String {
    format!("mcp-broker-{name}")
}

fn render(
    manifest: &Manifest,
    defaults: &Config,
    path: &Path,
    port: u16,
    host: bool,
    public_url: Option<&str>,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut server = defaults.server.clone();
    server.broker.api_http_bind = if host {
        ([127, 0, 0, 1], port).into()
    } else {
        ([0, 0, 0, 0], port).into()
    };
    // Managed workloads receive HTTP from the runtime or gateway that terminates TLS.
    server.tls = Default::default();
    if let Some(public_url) = public_url {
        server.public_mcp_url = Some(public_url.into());
    }
    let config = Config {
        server,
        mgmt: if manifest.spec.deployment == DeploymentMode::K8sEnvoy {
            defaults.mgmt.clone()
        } else {
            MgmtConfig {
                otel: defaults.mgmt.otel.clone(),
                ..MgmtConfig::default()
            }
        },
        logging: defaults.logging.clone(),
        cache: defaults.cache.clone(),
        secret: defaults.secret.clone(),
        broker: BrokerConfig {
            virtual_mcp_server: InstanceConfig {
                name: manifest.metadata.name.clone(),
                manifest: path.to_owned(),
            },
        },
        ..Config::default()
    };
    Ok((
        serde_yaml::to_string(&config)?.into_bytes(),
        serde_yaml::to_string(manifest)?.into_bytes(),
    ))
}

fn timeout(config: &Config) -> Duration {
    Duration::from_secs(config.server.deploy.startup_timeout_seconds.max(1))
}

async fn ready(base: &str, wait: Duration) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()?;
    let health = format!("{base}/healthz");
    let result = tokio::time::timeout(wait, async {
        loop {
            if client
                .get(&health)
                .send()
                .await
                .is_ok_and(|reply| reply.status().is_success())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    ensure!(result.is_ok(), "workload did not become ready at {health}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_workload_inherits_otel_without_binding_the_control_plane_management_port() {
        let manifest = Manifest::parse(include_str!(
            "../../../../etc/manifests/mcpserver/httpbin-mcp.yaml"
        ))
        .unwrap();
        let mut config = Config::default();
        config.mgmt.enabled = true;
        config.mgmt.port = 9999;
        config.mgmt.otel.enabled = true;
        config.mgmt.otel.endpoint = "https://collector.example.com:4317".into();
        config.mgmt.otel.sample_rate = 0.25;

        let (yaml, _) = render(
            &manifest,
            &config,
            Path::new("manifest.yaml"),
            8081,
            true,
            None,
        )
        .unwrap();
        let workload: Config = serde_yaml::from_slice(&yaml).unwrap();
        assert!(!workload.mgmt.enabled);
        assert!(workload.mgmt.otel.enabled);
        assert_eq!(workload.mgmt.otel.endpoint, config.mgmt.otel.endpoint);
        assert_eq!(workload.mgmt.otel.sample_rate, 0.25);
    }
}
