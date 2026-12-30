mod docker;
mod host;
mod kubernetes;

pub use docker::DockerBrokerDeployer;
pub use host::HostBrokerDeployer;
pub use kubernetes::EnvoyKubernetesBrokerDeployer;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{ensure, Result};
use async_trait::async_trait;

use mcpbroker_common::{
    config::{Config, MgmtConfig},
    model::{DeploymentMode, Manifest},
};

#[async_trait]
pub trait BrokerDeployer: Send + Sync {
    async fn start(
        &self,
        manifest: &Manifest,
        config: &Config,
        secret: Option<&SecretMount>,
    ) -> Result<String>;
    async fn stop(&self, name: &str, config: &Config) -> Result<()>;
    async fn running(&self, _name: &str, _config: &Config) -> Result<bool> {
        anyhow::bail!("workload inspection is unavailable for this deployer")
    }
}

pub struct SecretMount {
    pub path: PathBuf,
    pub contents: String,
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
    format!("mcpbroker-{name}")
}

pub fn named_workload(name: &str, mode: DeploymentMode, config: &Config) -> Result<String> {
    if mode == DeploymentMode::K8sEnvoy {
        kubernetes::workload_name(name, &config.broker.deploy)
    } else {
        Ok(workload_name(name))
    }
}

fn render(
    manifest: &Manifest,
    defaults: &Config,
    port: u16,
    host: bool,
    public_url: Option<&str>,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut server = defaults.server.clone();
    server.broker.bind = if host {
        ([127, 0, 0, 1], port).into()
    } else {
        ([0, 0, 0, 0], port).into()
    };
    // Managed workloads receive HTTP from the runtime or gateway that terminates TLS.
    server.tls = Default::default();
    let mut broker = defaults.broker.clone();
    broker.authguard_integration = Default::default();
    if let Some(public_url) = public_url {
        broker.public_mcp_url = Some(public_url.into());
    }
    let config = Config {
        server,
        mgmt: if manifest.spec.deployment == DeploymentMode::K8sEnvoy {
            MgmtConfig {
                observability: Default::default(),
                ..defaults.mgmt.clone()
            }
        } else {
            MgmtConfig {
                otel: defaults.mgmt.otel.clone(),
                ..MgmtConfig::default()
            }
        },
        logging: defaults.logging.clone(),
        cache: defaults.cache.clone(),
        broker,
        ..Config::default()
    };
    let mut runtime_manifest = manifest.clone();
    runtime_manifest.spec.native_tool_groups = None;
    runtime_manifest.spec.expose = None;
    for tool in &mut runtime_manifest.spec.native_tools {
        tool.original_operation_id = None;
    }
    for backend in &mut runtime_manifest.spec.backends {
        backend.openapi = None;
        backend.openapi_path = None;
    }
    Ok((
        serde_yaml::to_string(&config)?.into_bytes(),
        serde_yaml::to_string(&runtime_manifest)?.into_bytes(),
    ))
}

fn timeout(config: &Config) -> Duration {
    Duration::from_secs(config.broker.deploy.startup_timeout_seconds.max(1))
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
            "../../../../etc/manifests/mcpserver/httpbin.v1.virtualmcpserver.yaml"
        ))
        .unwrap();
        let mut config = Config::default();
        config.mgmt.enabled = true;
        config.mgmt.port = 9999;
        config.mgmt.otel.enabled = true;
        config.mgmt.otel.endpoint = "https://collector.example.com:4317".into();
        config.mgmt.otel.sample_rate = 0.25;
        config.broker.protocol.namespace_separator =
            mcpbroker_common::model::NamespaceSeparator::Single;

        let (yaml, _) = render(&manifest, &config, 8081, true, None).unwrap();
        let workload: Config = serde_yaml::from_slice(&yaml).unwrap();
        assert!(!workload.mgmt.enabled);
        assert!(workload.mgmt.otel.enabled);
        assert_eq!(workload.mgmt.otel.endpoint, config.mgmt.otel.endpoint);
        assert_eq!(workload.mgmt.otel.sample_rate, 0.25);
        assert_eq!(
            workload.broker.protocol.namespace_separator,
            config.broker.protocol.namespace_separator
        );
    }
}
