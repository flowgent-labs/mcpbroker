use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

use crate::model::{DeploymentMode, NamespaceSeparator};

use super::{ArtifactConfig, ControllerConfig, HttpRoleConfig};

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
    pub secret_mount_dir: PathBuf,
    pub deploy: DeployConfig,
    pub deployment: DeploymentConfig,
    pub controller: ControllerConfig,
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
            secret_mount_dir: "/run/secrets/mcpbroker/broker".into(),
            deploy: DeployConfig::default(),
            deployment: DeploymentConfig::default(),
            controller: ControllerConfig::default(),
        }
    }
}

impl BrokerConfig {
    pub fn secret_path(&self, name: &str) -> anyhow::Result<PathBuf> {
        crate::model::validate_name(name)?;
        anyhow::ensure!(
            self.secret_mount_dir.is_absolute()
                && self.secret_mount_dir.components().all(|part| !matches!(
                    part,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )),
            "broker.secret_mount_dir must be an absolute directory"
        );
        Ok(self.secret_mount_dir.join(format!("{name}.env")))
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

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeploymentConfig {
    pub replica_count: usize,
}

impl Default for DeploymentConfig {
    fn default() -> Self {
        Self { replica_count: 1 }
    }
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

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeployConfig {
    pub allowed_modes: Vec<DeploymentMode>,
    pub state_dir: PathBuf,
    pub startup_timeout_seconds: u64,
    pub image: String,
    pub container_port: u16,
    pub docker_network: Option<String>,
    pub docker_publish_ip: String,
    pub docker_endpoint_host: String,
    pub namespace: String,
    pub kubernetes_workload_prefix: String,
    pub gateway_name: String,
    pub gateway_namespace: Option<String>,
    pub gateway_section_name: Option<String>,
    pub gateway_hostname: String,
    pub gateway_scheme: String,
    pub gateway_port: Option<u16>,
    pub workload_env: Vec<String>,
    pub workload_secret_name: String,
}

impl Default for DeployConfig {
    fn default() -> Self {
        Self {
            allowed_modes: vec![DeploymentMode::Host],
            state_dir: "data/workloads".into(),
            startup_timeout_seconds: 30,
            image: "mcpbroker:local".into(),
            container_port: 8081,
            docker_network: None,
            docker_publish_ip: "127.0.0.1".into(),
            docker_endpoint_host: "127.0.0.1".into(),
            namespace: "default".into(),
            kubernetes_workload_prefix: "mcpbroker".into(),
            gateway_name: "envoy".into(),
            gateway_namespace: None,
            gateway_section_name: None,
            gateway_hostname: String::new(),
            gateway_scheme: "https".into(),
            gateway_port: None,
            workload_env: Vec::new(),
            workload_secret_name: String::new(),
        }
    }
}
