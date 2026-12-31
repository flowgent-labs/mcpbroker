mod docker;
mod host;
mod kubernetes;

pub use docker::DockerBrokerDeployer;
pub use host::HostBrokerDeployer;
pub use kubernetes::KubernetesBrokerDeployer;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{ensure, Result};
use async_trait::async_trait;

use mcpbroker_common::{
    config::{Config, MgmtConfig},
    model::{DeploymentMode, Manifest, NativeTool},
    route::vms::{INVENTORY_PATH, INVENTORY_TOKEN_HEADER},
};

#[async_trait]
pub trait BrokerDeployer: Send + Sync {
    async fn start(
        &self,
        manifest: &Manifest,
        config: &Config,
        secret: Option<&SecretMount>,
    ) -> Result<StartedBroker>;
    async fn stop(&self, name: &str, config: &Config) -> Result<()>;
    async fn running(&self, _name: &str, _config: &Config) -> Result<bool> {
        anyhow::bail!("workload inspection is unavailable for this deployer")
    }
}

pub(crate) struct StartedBroker {
    pub(crate) endpoint: String,
    pub(crate) native_tools: Option<Vec<NativeTool>>,
}

pub(super) fn inventory_token(manifest: &Manifest) -> Option<String> {
    (manifest.spec.needs_native_tools() || !manifest.spec.native_tools.is_empty())
        .then(|| uuid::Uuid::new_v4().to_string())
}

pub(super) async fn read_inventory(
    endpoint: &str,
    token: Option<&str>,
) -> Result<Option<Vec<NativeTool>>> {
    let Some(token) = token else {
        return Ok(None);
    };
    let mut url = mcpbroker_common::model::url(endpoint)?;
    url.set_path(INVENTORY_PATH);
    let tools = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?
        .get(url)
        .header(INVENTORY_TOKEN_HEADER, token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(Some(tools))
}

#[derive(Debug, thiserror::Error)]
#[error("broker.deploy.host.port_range is exhausted")]
pub(crate) struct HostPortsExhausted;

pub struct SecretMount {
    pub path: PathBuf,
    pub contents: String,
}

#[derive(Default)]
pub struct Deployers {
    host: HostBrokerDeployer,
    docker: DockerBrokerDeployer,
    kubernetes: KubernetesBrokerDeployer,
}

impl Deployers {
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn select(&self, mode: DeploymentMode) -> &dyn BrokerDeployer {
        match mode {
            DeploymentMode::Host => &self.host,
            DeploymentMode::Docker => &self.docker,
            DeploymentMode::Kubernetes => &self.kubernetes,
        }
    }
}

pub fn workload_name(name: &str) -> String {
    format!("mcpbroker-{name}")
}

pub fn named_workload(name: &str, mode: DeploymentMode, config: &Config) -> Result<String> {
    if mode == DeploymentMode::Kubernetes {
        kubernetes::workload_name(name, &config.broker.deploy.kubernetes)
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
    if !host {
        broker.manifests_dir = "/etc/mcpbroker-instance/openapi".into();
    }
    let config = Config {
        server,
        mgmt: if broker.deploy.mode == DeploymentMode::Kubernetes {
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
    let mut definition = manifest.clone();
    if definition.spec.native_tool_groups.is_some() {
        definition.spec.native_tools.clear();
    }
    Ok((
        serde_yaml::to_string(&config)?.into_bytes(),
        serde_yaml::to_string(&definition)?.into_bytes(),
    ))
}

const INSTANCE_DIR: &str = "/etc/mcpbroker-instance";
const BROKER_ARGS: [&str; 5] = [
    "broker",
    "-f",
    "/etc/mcpbroker-instance/manifest.yaml",
    "--config",
    "/etc/mcpbroker-instance/config.yaml",
];

fn workload_dir(name: &str) -> PathBuf {
    PathBuf::from("data/workloads").join(name)
}

fn artifact_credentials(config: &Config) -> Result<Vec<(String, String)>> {
    [&config.broker.artifacts, &config.broker.tfs]
        .into_iter()
        .flatten()
        .filter(|settings| !settings.secret_ref.is_empty())
        .map(|settings| {
            let name = settings.secret_ref.clone();
            Ok((name.clone(), config.secrets.resolve(&name)?))
        })
        .collect()
}

fn schema_files(manifest: &Manifest, config: &Config) -> Result<Vec<(String, Vec<u8>)>> {
    if !manifest
        .spec
        .backends
        .iter()
        .any(|backend| backend.openapi_ref.is_some())
        && !manifest
            .spec
            .native_tool_groups
            .iter()
            .flatten()
            .any(|group| group.openapi_ref.is_some())
    {
        return Ok(Vec::new());
    }
    let catalog = &config.broker.manifests_dir;
    mcpbroker_common::openapi::assets(catalog)?
        .into_iter()
        .map(|path| {
            let relative = path.strip_prefix(catalog)?;
            let name = relative
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("invalid OpenAPI asset path"))?;
            Ok((name.to_owned(), std::fs::read(path)?))
        })
        .collect()
}

fn timeout(config: &Config) -> Duration {
    Duration::from_secs(config.controller.reconcile.startup_timeout_seconds)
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
