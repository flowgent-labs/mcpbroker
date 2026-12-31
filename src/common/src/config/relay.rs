use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::model::{
    url, validate_namespace, BackendTls, NamespaceSeparator, RelayTunnel, TunnelTlsMode,
    UpstreamAuth,
};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayConfig {
    #[serde(skip)]
    pub transport: TransportConfig,
    pub backends: RelayBackends,
    pub bridge: BridgeConfig,
    #[serde(skip_serializing_if = "HeartbeatConfig::is_default")]
    pub heartbeat: HeartbeatConfig,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayBackends {
    pub allow_dynamic_service_routing: bool,
    #[serde(with = "services")]
    pub services: BTreeMap<String, RelayBackend>,
}

mod services {
    use super::*;

    #[derive(Deserialize, Serialize)]
    struct NamedBackend {
        name: String,
        #[serde(flatten)]
        backend: RelayBackend,
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        input: D,
    ) -> std::result::Result<BTreeMap<String, RelayBackend>, D::Error> {
        let mut services = BTreeMap::new();
        for NamedBackend { name, backend } in Vec::deserialize(input)? {
            if services.insert(name.clone(), backend).is_some() {
                return Err(serde::de::Error::custom(format!(
                    "duplicate relay service {name}"
                )));
            }
        }
        Ok(services)
    }

    pub(super) fn serialize<S: serde::Serializer>(
        services: &BTreeMap<String, RelayBackend>,
        output: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        output.collect_seq(services.iter().map(|(name, backend)| NamedBackend {
            name: name.clone(),
            backend: backend.clone(),
        }))
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct HeartbeatConfig {
    pub api_url: String,
    pub secret_ref: String,
    pub transport: String,
    pub node_id: String,
    pub advertised_endpoint: Option<String>,
    #[serde(with = "humantime_serde")]
    pub interval: Duration,
    #[serde(with = "humantime_serde")]
    pub offline_after: Duration,
}

impl HeartbeatConfig {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            api_url: String::new(),
            secret_ref: String::new(),
            transport: "default".into(),
            node_id: String::new(),
            advertised_endpoint: None,
            interval: Duration::from_secs(10),
            offline_after: Duration::from_secs(30),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransportKind {
    #[default]
    File,
    Connect,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TransportConfig {
    #[serde(rename = "type")]
    pub kind: TransportKind,
    pub file: FileQueueConfig,
    pub connect: ConnectConfig,
}

impl RelayConfig {
    pub fn configure_tunnel(
        &mut self,
        tunnel: &RelayTunnel,
        mailbox: Option<PathBuf>,
    ) -> Result<()> {
        tunnel.validate()?;
        self.transport.kind = tunnel.kind;
        match tunnel.kind {
            TransportKind::File => {
                let endpoint = reqwest::Url::parse(tunnel.endpoint())?;
                let path = endpoint.to_file_path().ok();
                ensure!(
                    path.is_some() || mailbox.is_some(),
                    "a Relay FILE listener needs a file URI or --mailbox-path"
                );
                self.transport.file.mode = tunnel.tls.mode;
                self.transport
                    .file
                    .psk_secret_ref
                    .clone_from(&tunnel.tls.psk_secret_ref);
                self.transport.file.poll_interval = self
                    .bridge
                    .poll_interval
                    .unwrap_or(Duration::from_millis(500));
                self.transport.file.mbox_vm_path = path.clone().or_else(|| mailbox.clone());
                self.transport.file.mbox_host_path = mailbox.or(path);
            }
            TransportKind::Connect => {
                ensure!(
                    mailbox.is_none(),
                    "--mailbox-path applies only to FILE tunnels"
                );
                self.transport.connect.listen = self.bridge.listen;
                self.transport.connect.timeout = self.bridge.timeout;
                self.transport.connect.tunnel = Some(tunnel.clone());
            }
        }
        Ok(())
    }

    pub(super) fn validate(&self, separator: NamespaceSeparator) -> Result<()> {
        let heartbeat = &self.heartbeat;
        crate::model::validate_name(&heartbeat.transport)?;
        ensure!(
            !heartbeat.interval.is_zero() && heartbeat.offline_after > heartbeat.interval,
            "relay heartbeat requires an interval shorter than offline_after"
        );
        if !heartbeat.api_url.is_empty() {
            url(&heartbeat.api_url)?;
            crate::model::validate_name(&heartbeat.node_id)?;
            if let Some(endpoint) = &heartbeat.advertised_endpoint {
                url(endpoint)?;
            }
        }
        ensure!(
            !self.bridge.timeout.is_zero()
                && self
                    .bridge
                    .poll_interval
                    .is_none_or(|interval| !interval.is_zero()),
            "relay timeouts and poll intervals must be positive"
        );
        for (name, backend) in &self.backends.services {
            validate_namespace(name, separator.as_str())?;
            match backend {
                RelayBackend::Api(backend) => {
                    let endpoint = url(&backend.endpoint)
                        .with_context(|| format!("relayer.backends.{name}.endpoint"))?;
                    if let Some(tls) = &backend.tls {
                        tls.validate(&endpoint)?;
                    }
                    if let Some(auth) = &backend.auth {
                        ensure!(
                            backend.secret_ref.is_empty() || !auth.configured(),
                            "relayer.backends.{name} must choose auth or secret_ref"
                        );
                        if auth.oidc.enabled {
                            url(&auth.oidc.discovery_url)?;
                            ensure!(
                                !auth.oidc.client_id.is_empty(),
                                "Relay upstream OIDC requires a client_id"
                            );
                        }
                    }
                }
                RelayBackend::Relay(peer) => {
                    url(&peer.endpoint)
                        .with_context(|| format!("relayer.backends.{name}.endpoint"))?;
                    ensure!(
                        peer.timeout.is_none_or(|timeout| !timeout.is_zero()),
                        "relayer.backends.{name}.timeout must be positive"
                    );
                }
                RelayBackend::Database(target) => {
                    if self.transport.kind == TransportKind::File {
                        ensure!(
                            cfg!(unix),
                            "database FILE relay requires Unix filesystem support"
                        );
                        ensure!(
                            self.transport.file.mbox_vm_path.is_some()
                                && self.transport.file.mbox_host_path.is_some(),
                            "TCP backends require a shared FILE mailbox"
                        );
                    }
                    target
                        .authority()
                        .with_context(|| format!("relayer.backends.{name}.endpoint"))?;
                }
                RelayBackend::Command(backend) => {
                    ensure!(
                        !backend.timeout.is_zero() && backend.file_max_bytes > 0,
                        "relayer.backends.{name} timeout and file_max_bytes must be positive"
                    );
                    if let Some(permissions) = &backend.permissions {
                        crate::model::permissions::Permissions::new(permissions.clone())
                            .with_context(|| format!("relayer.backends.{name}.permissions"))?;
                    }
                    if let Some(endpoint) = &backend.endpoint {
                        ensure!(backend.permissions.is_none() && backend.allow_executables.is_none()
                            && backend.allowlist.is_empty() && backend.rules.is_empty()
                            && backend.stdin.is_empty() && backend.allowed_flags.is_empty(),
                            "relayer.backends.{name} delegates execution and cannot specify a local policy");
                        if let Some(peer) = self.backends.services.get(endpoint) {
                            ensure!(
                                matches!(peer, RelayBackend::Relay(_)),
                                "relayer.backends.{name}.endpoint must reference a relay backend"
                            );
                        } else {
                            url(endpoint)
                                .with_context(|| format!("relayer.backends.{name}.endpoint"))?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectConfig {
    pub listen: SocketAddr,
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    #[serde(skip)]
    pub tunnel: Option<RelayTunnel>,
    #[serde(skip)]
    pub acceptor: Option<tokio_rustls::TlsAcceptor>,
}

impl Default for ConnectConfig {
    fn default() -> Self {
        Self {
            listen: ([127, 0, 0, 1], 8081).into(),
            timeout: Duration::from_secs(60),
            tunnel: None,
            acceptor: None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileQueueConfig {
    pub mode: TunnelTlsMode,
    pub psk_secret_ref: String,
    pub secret_ref: String,
    #[serde(with = "humantime_serde")]
    pub poll_interval: Duration,
    pub mbox_vm_path: Option<PathBuf>,
    pub mbox_host_path: Option<PathBuf>,
}

impl Default for FileQueueConfig {
    fn default() -> Self {
        Self {
            mode: TunnelTlsMode::Psk,
            psk_secret_ref: String::new(),
            secret_ref: String::new(),
            poll_interval: Duration::from_millis(500),
            mbox_vm_path: Some(crate::model::DEFAULT_FILE_TUNNEL_PATH.into()),
            mbox_host_path: Some(crate::model::DEFAULT_FILE_TUNNEL_PATH.into()),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BridgeConfig {
    pub listen: SocketAddr,
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    #[serde(default, with = "humantime_serde")]
    pub poll_interval: Option<Duration>,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            listen: ([127, 0, 0, 1], 8080).into(),
            timeout: Duration::from_secs(60),
            poll_interval: None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RelayBackend {
    Api(ApiBackend),
    Relay(RelayPeer),
    Database(DatabaseBackend),
    Command(CommandConfig),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseBackend {
    pub endpoint: String,
}

impl DatabaseBackend {
    pub fn authority(&self) -> Result<(String, u16)> {
        let endpoint = reqwest::Url::parse(&self.endpoint)?;
        let host = endpoint
            .host_str()
            .context("TCP endpoint requires a host")?;
        let port = endpoint
            .port()
            .filter(|port| *port != 0)
            .context("TCP endpoint requires a port")?;
        ensure!(
            endpoint.scheme() == "tcp"
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && matches!(endpoint.path(), "" | "/")
                && endpoint.query().is_none()
                && endpoint.fragment().is_none(),
            "TCP endpoint must be tcp://host:port"
        );
        Ok((host.trim_matches(['[', ']']).into(), port))
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApiBackend {
    pub endpoint: String,
    #[serde(default = "authorization")]
    pub auth_header: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret_ref: String,
    pub strip_meta: Option<bool>,
    pub tls: Option<BackendTls>,
    pub auth: Option<UpstreamAuth>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RelayPeer {
    pub endpoint: String,
    #[serde(default, with = "humantime_serde")]
    pub timeout: Option<Duration>,
}

pub struct RelayApi {
    pub endpoint: String,
    pub auth_header: String,
    pub secret_ref: String,
    pub strip_meta: Option<bool>,
    pub timeout: Option<Duration>,
    pub tls: Option<BackendTls>,
    pub auth: Option<UpstreamAuth>,
}

impl From<&ApiBackend> for RelayApi {
    fn from(settings: &ApiBackend) -> Self {
        Self {
            endpoint: settings.endpoint.clone(),
            auth_header: settings.auth_header.clone(),
            secret_ref: settings.secret_ref.clone(),
            strip_meta: settings.strip_meta,
            timeout: None,
            tls: settings.tls.clone(),
            auth: settings.auth.clone(),
        }
    }
}

impl From<&RelayPeer> for RelayApi {
    fn from(settings: &RelayPeer) -> Self {
        Self {
            endpoint: settings.endpoint.clone(),
            auth_header: authorization(),
            secret_ref: String::new(),
            strip_meta: None,
            timeout: settings.timeout,
            tls: None,
            auth: None,
        }
    }
}

fn authorization() -> String {
    "Authorization".into()
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    pub file_max_bytes: usize,
    pub allowlist: BTreeMap<String, Vec<String>>,
    pub allow_executables: Option<Vec<String>>,
    pub rules: BTreeMap<String, CommandRule>,
    pub permissions: Option<CommandPermissions>,
    pub allowed_flags: BTreeMap<String, Vec<String>>,
    pub stdin: BTreeMap<String, CommandStdinPolicy>,
}

impl Default for CommandConfig {
    fn default() -> Self {
        Self {
            endpoint: None,
            timeout: Duration::from_secs(30),
            file_max_bytes: 128 * 1024 * 1024,
            allowlist: BTreeMap::new(),
            allow_executables: None,
            rules: BTreeMap::new(),
            permissions: None,
            allowed_flags: BTreeMap::new(),
            stdin: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandStdinPolicy {
    Raw,
    FlinkDeployment { namespace: String },
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandPermissions {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Option<Vec<String>>,
    pub prefix_envs: Option<Vec<String>>,
}

impl CommandPermissions {
    pub fn for_executables(names: &[String]) -> Self {
        Self {
            allow: names
                .iter()
                .flat_map(|name| {
                    ["Bash", "PowerShell", "WinDOS"].map(|shell| format!("{shell}({name} *)"))
                })
                .collect(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRule {
    pub program: PathBuf,
    #[serde(default = "bash")]
    pub shell: String,
    #[serde(default)]
    pub argv: Vec<Vec<String>>,
    #[serde(default)]
    pub write_argv: Vec<Vec<String>>,
    #[serde(default)]
    pub allow_write: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn bash() -> String {
    "bash".into()
}
