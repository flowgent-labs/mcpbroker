use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

use crate::model::{DeploymentMode, NamespaceSeparator};

use super::{ArtifactConfig, HttpRoleConfig};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrokerConfig {
    pub protocol: BrokerProtocol,
    pub manifests_dir: PathBuf,
    pub import_manifests_on_start: bool,
    pub allow_local_commands: bool,
    pub web_root: PathBuf,
    pub public_mcp_url: Option<String>,
    pub authguard_remote: String,
    #[serde(skip_serializing_if = "AuthGuardIntegration::is_default")]
    pub authguard_integration: AuthGuardIntegration,
    pub auth: AuthConfig,
    pub artifacts: Option<ArtifactConfig>,
    pub tfs: Option<ArtifactConfig>,
    pub allowed_origins: Vec<String>,
    pub allowed_upstream_hosts: Option<Vec<String>>,
    #[serde(skip_serializing)]
    pub master_key: String,
    pub secret_dir: PathBuf,
    pub deploy: DeployConfig,
}

impl Default for BrokerConfig {
    fn default() -> Self {
        Self {
            protocol: BrokerProtocol::default(),
            manifests_dir: "etc/manifests/mcpserver".into(),
            import_manifests_on_start: true,
            allow_local_commands: true,
            web_root: "web/dist".into(),
            public_mcp_url: None,
            authguard_remote: String::new(),
            authguard_integration: AuthGuardIntegration::default(),
            auth: AuthConfig::default(),
            artifacts: None,
            tfs: None,
            allowed_origins: Vec::new(),
            allowed_upstream_hosts: None,
            master_key: String::new(),
            secret_dir: "/run/secrets/mcpbroker/broker".into(),
            deploy: DeployConfig::default(),
        }
    }
}

impl BrokerConfig {
    pub fn secret_path(&self, name: &str) -> anyhow::Result<PathBuf> {
        crate::model::validate_name(name)?;
        anyhow::ensure!(
            self.secret_dir.is_absolute()
                && self.secret_dir.components().all(|part| !matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )),
            "broker.secret_dir must be an absolute directory"
        );
        Ok(self.secret_dir.join(format!("{name}.env")))
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AuthGuardIntegration {
    pub enabled: bool,
    pub application_id: String,
    pub browser_session: bool,
    pub management_url: String,
    pub management_secret_ref: String,
    pub management_ca_secret_ref: String,
}

impl Default for AuthGuardIntegration {
    fn default() -> Self {
        Self {
            enabled: false,
            application_id: "mcpbroker".into(),
            browser_session: true,
            management_url: String::new(),
            management_secret_ref: String::new(),
            management_ca_secret_ref: String::new(),
        }
    }
}

impl AuthGuardIntegration {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrokerProtocol {
    pub namespace_separator: NamespaceSeparator,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthConfig {
    pub oidc: OidcConfig,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OidcConfig {
    pub enabled: bool,
    pub discovery_url: String,
    pub audience: String,
    pub client_id: String,
    pub scopes: String,
    pub required_scope: String,
    pub enable_client_token_claim_forward: bool,
    pub additional_client_token_claim_forward: Vec<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Performance {
    pub read_timeout_seconds: Option<u64>,
    pub write_timeout_seconds: Option<u64>,
    pub idle_timeout_seconds: Option<u64>,
    pub max_concurrency: Option<usize>,
}

impl Performance {
    pub fn apply(&self, http: &mut HttpRoleConfig) {
        if let Some(value) = self.read_timeout_seconds {
            http.timeout = Duration::from_secs(value);
        }
        if let Some(value) = self.write_timeout_seconds {
            http.write_timeout = Duration::from_secs(value);
        }
        if let Some(value) = self.idle_timeout_seconds {
            http.idle_timeout = Duration::from_secs(value);
        }
        if let Some(value) = self.max_concurrency {
            http.max_in_flight_requests = value;
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeployConfig {
    pub mode: DeploymentMode,
    pub domain: String,
    pub host: HostDeployConfig,
    pub docker: DockerDeployConfig,
    pub kubernetes: KubernetesDeployConfig,
}

impl DeployConfig {
    pub fn endpoint(&self, name: &str) -> Option<String> {
        (!self.domain.is_empty()).then(|| {
            let port = (self.mode == DeploymentMode::Kubernetes)
                .then_some(self.kubernetes.gateway_port)
                .flatten()
                .filter(|port| *port != 443)
                .map_or_else(String::new, |port| format!(":{port}"));
            format!("https://{}{port}/{name}", self.domain)
        })
    }

    pub fn public_endpoint(&self, name: &str) -> Option<String> {
        if self.mode == DeploymentMode::Kubernetes && self.kubernetes.ingress == IngressMode::None {
            return None;
        }
        self.endpoint(name)
    }

    pub(super) fn validate(&self) -> anyhow::Result<()> {
        if !self.domain.is_empty() {
            let parsed = reqwest::Url::parse(&format!("https://{}", self.domain))?;
            anyhow::ensure!(
                parsed.host_str() == Some(self.domain.as_str())
                    && parsed.path() == "/"
                    && parsed.username().is_empty()
                    && parsed.password().is_none()
                    && parsed.query().is_none()
                    && parsed.fragment().is_none(),
                "broker.deploy.domain must be a lowercase DNS hostname"
            );
        }
        self.host.ports()?;
        if self.mode == DeploymentMode::Kubernetes && self.kubernetes.ingress != IngressMode::None {
            anyhow::ensure!(
                !self.domain.is_empty(),
                "broker.deploy.domain is required for Kubernetes ingress"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostDeployConfig {
    pub port_range: String,
}

impl Default for HostDeployConfig {
    fn default() -> Self {
        Self {
            port_range: "18000-18999".into(),
        }
    }
}

impl HostDeployConfig {
    pub fn ports(&self) -> anyhow::Result<std::ops::RangeInclusive<u16>> {
        use anyhow::Context as _;
        let (first, last) = self
            .port_range
            .split_once('-')
            .context("host.port_range must use FIRST-LAST")?;
        let (first, last): (u16, u16) = (first.parse()?, last.parse()?);
        anyhow::ensure!(first > 0 && first <= last, "invalid host.port_range");
        Ok(first..=last)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DockerDeployConfig {
    pub image: String,
    pub container_port: u16,
    pub network: Option<String>,
    pub publish_ip: String,
    pub endpoint_host: String,
}

impl Default for DockerDeployConfig {
    fn default() -> Self {
        Self {
            image: "mcpbroker/mcpbroker:latest".into(),
            container_port: 8081,
            network: None,
            publish_ip: "127.0.0.1".into(),
            endpoint_host: "127.0.0.1".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IngressMode {
    Envoy,
    #[default]
    Nginx,
    None,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct KubernetesDeployConfig {
    pub ingress: IngressMode,
    pub kube_auth: PathBuf,
    pub image: String,
    pub container_port: u16,
    pub workload_prefix: String,
    pub gateway_name: String,
    pub gateway_namespace: Option<String>,
    pub gateway_section_name: Option<String>,
    pub gateway_port: Option<u16>,
    pub workload_secret_name: String,
}

impl Default for KubernetesDeployConfig {
    fn default() -> Self {
        Self {
            ingress: IngressMode::Nginx,
            kube_auth: PathBuf::new(),
            image: "mcpbroker/mcpbroker:latest".into(),
            container_port: 8081,
            workload_prefix: "mcpbroker".into(),
            gateway_name: "envoy".into(),
            gateway_namespace: None,
            gateway_section_name: None,
            gateway_port: None,
            workload_secret_name: String::new(),
        }
    }
}
