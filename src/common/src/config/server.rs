use std::{net::SocketAddr, path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

use crate::model::DeploymentMode;

use super::ControllerConfig;

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub api: HttpRoleConfig,
    pub broker: HttpRoleConfig,
    pub tls: TlsConfig,
    #[serde(with = "humantime_serde")]
    pub shutdown_timeout: Duration,
    pub request: RequestConfig,
    pub response: ResponseConfig,
    pub performance: PerformanceConfig,
    pub deployment: DeploymentConfig,
    pub mode: ServerMode,
    pub manifests_dir: PathBuf,
    pub import_manifests_on_start: Option<bool>,
    pub web_root: PathBuf,
    pub public_mcp_url: Option<String>,
    pub write_timeout_seconds: u64,
    pub idle_timeout_seconds: u64,
    pub auth: AuthConfig,
    pub deploy: DeployConfig,
    pub allowed_origins: Vec<String>,
    pub allowed_upstream_hosts: Vec<String>,
    pub authguard_remote: String,
    pub controller: ControllerConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            api: HttpRoleConfig::new("mcp-broker-api"),
            broker: HttpRoleConfig::new("mcp-broker"),
            tls: TlsConfig::default(),
            shutdown_timeout: Duration::from_secs(5),
            request: RequestConfig::default(),
            response: ResponseConfig::default(),
            performance: PerformanceConfig::default(),
            deployment: DeploymentConfig::default(),
            mode: ServerMode::Local,
            manifests_dir: "etc/manifests/mcpserver".into(),
            import_manifests_on_start: None,
            web_root: "web/dist".into(),
            public_mcp_url: None,
            write_timeout_seconds: 60,
            idle_timeout_seconds: 120,
            auth: AuthConfig::default(),
            deploy: DeployConfig::default(),
            allowed_origins: vec![],
            allowed_upstream_hosts: vec![],
            authguard_remote: String::new(),
            controller: ControllerConfig::default(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpRoleConfig {
    pub service_name: String,
    pub api_http_bind: SocketAddr,
}

impl Default for HttpRoleConfig {
    fn default() -> Self {
        Self::new("mcp-broker")
    }
}

impl HttpRoleConfig {
    fn new(name: &str) -> Self {
        Self {
            service_name: name.into(),
            api_http_bind: ([127, 0, 0, 1], 8081).into(),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    pub certificate_base64: String,
    pub private_key_base64: String,
}

impl TlsConfig {
    pub fn enabled(&self) -> bool {
        !self.certificate_base64.is_empty() || !self.private_key_base64.is_empty()
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RequestConfig {
    pub trusted_proxies: Vec<super::TrustedProxy>,
    pub max_message_bytes: usize,
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
}

impl Default for RequestConfig {
    fn default() -> Self {
        Self {
            trusted_proxies: vec![],
            max_message_bytes: 8 * 1024 * 1024,
            timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResponseConfig {
    pub max_message_bytes: usize,
}

impl Default for ResponseConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PerformanceConfig {
    pub worker_threads: usize,
    pub max_in_flight_requests: usize,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            worker_threads: 2,
            max_in_flight_requests: 64,
        }
    }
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

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMode {
    Local,
    Online,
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
    pub fn apply(&self, server: &mut ServerConfig) {
        if let Some(value) = self.read_timeout_seconds {
            server.request.timeout = Duration::from_secs(value);
        }
        if let Some(value) = self.write_timeout_seconds {
            server.write_timeout_seconds = value;
        }
        if let Some(value) = self.idle_timeout_seconds {
            server.idle_timeout_seconds = value;
        }
        if let Some(value) = self.max_concurrency {
            server.performance.max_in_flight_requests = value;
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
    pub gateway_name: String,
    pub gateway_namespace: Option<String>,
    pub gateway_section_name: Option<String>,
    pub gateway_hostname: String,
    pub gateway_scheme: String,
    pub gateway_port: Option<u16>,
}

impl Default for DeployConfig {
    fn default() -> Self {
        Self {
            allowed_modes: vec![DeploymentMode::Host],
            state_dir: "data/workloads".into(),
            startup_timeout_seconds: 30,
            image: "mcp-broker:local".into(),
            container_port: 8081,
            docker_network: None,
            docker_publish_ip: "127.0.0.1".into(),
            docker_endpoint_host: "127.0.0.1".into(),
            namespace: "default".into(),
            gateway_name: "envoy".into(),
            gateway_namespace: None,
            gateway_section_name: None,
            gateway_hostname: String::new(),
            gateway_scheme: "https".into(),
            gateway_port: None,
        }
    }
}
