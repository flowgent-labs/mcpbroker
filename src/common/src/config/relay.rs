use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayConfig {
    pub transport: TransportConfig,
    pub proxy: ProxyConfig,
    pub server: RelayServerConfig,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TransportConfig {
    #[serde(rename = "type")]
    pub kind: String,
    pub file_queue: FileQueueConfig,
    #[serde(flatten)]
    pub options: BTreeMap<String, serde_yaml::Value>,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            kind: "file_queue".into(),
            file_queue: FileQueueConfig::default(),
            options: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileQueueConfig {
    pub encrypt_key: String,
    #[serde(with = "humantime_serde")]
    pub poll_interval: Duration,
    pub outbox_dir_on_vm: PathBuf,
    pub inbox_root_on_host: PathBuf,
    pub mbox_vm_path: Option<PathBuf>,
    pub mbox_host_path: Option<PathBuf>,
}

impl Default for FileQueueConfig {
    fn default() -> Self {
        Self {
            encrypt_key: String::new(),
            poll_interval: Duration::from_millis(500),
            outbox_dir_on_vm: ".cache".into(),
            inbox_root_on_host: ".".into(),
            mbox_vm_path: None,
            mbox_host_path: None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxyConfig {
    pub listen: SocketAddr,
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    #[serde(default, with = "humantime_serde")]
    pub poll_interval: Option<Duration>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            listen: ([127, 0, 0, 1], 8080).into(),
            timeout: Duration::from_secs(60),
            poll_interval: None,
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayServerConfig {
    pub upstream: RelayUpstreamConfig,
    pub command: CommandConfig,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct RelayUpstreamConfig {
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    pub strip_meta: bool,
    #[serde(flatten)]
    pub targets: BTreeMap<String, RelayUpstream>,
}

impl Default for RelayUpstreamConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            strip_meta: true,
            targets: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RelayUpstream {
    pub url: String,
    #[serde(default = "authorization")]
    pub auth_header: String,
    pub auth_env: Option<String>,
    pub auth_value: Option<String>,
    pub strip_meta: Option<bool>,
}

fn authorization() -> String {
    "Authorization".into()
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandConfig {
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    pub file_max_bytes: usize,
    pub allowlist: BTreeMap<String, Vec<String>>,
    pub rules: BTreeMap<String, CommandRule>,
    pub permissions: Option<CommandPermissions>,
    pub allowed_flags: BTreeMap<String, Vec<String>>,
}

impl Default for CommandConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            file_max_bytes: 128 * 1024 * 1024,
            allowlist: BTreeMap::new(),
            rules: BTreeMap::new(),
            permissions: None,
            allowed_flags: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandPermissions {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Option<Vec<String>>,
    pub prefix_envs: Option<Vec<String>>,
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

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StandaloneRelay {
    queue: FileQueueConfig,
    proxy: ProxyConfig,
    server: RelayServerConfig,
    logging: super::LoggingConfig,
}

pub(super) fn standalone(value: &serde_yaml::Value) -> anyhow::Result<Option<super::Config>> {
    let source_server = value
        .get("server")
        .is_some_and(|server| server.get("command").is_some() || server.get("upstream").is_some());
    if value.get("relay").is_some()
        || value.get("queue").is_none() && value.get("proxy").is_none() && !source_server
    {
        return Ok(None);
    }
    let StandaloneRelay {
        mut queue,
        proxy,
        server,
        logging,
    } = serde_yaml::from_value(value.clone())?;
    queue
        .mbox_vm_path
        .get_or_insert_with(|| "/workspace/.cache".into());
    queue.mbox_host_path.get_or_insert_with(|| {
        if cfg!(windows) {
            PathBuf::from(r"C:\workspace\my-projects\.cache")
        } else {
            PathBuf::from("/workspace/.cache")
        }
    });
    Ok(Some(super::Config {
        relay: RelayConfig {
            transport: TransportConfig {
                file_queue: queue,
                ..Default::default()
            },
            proxy,
            server,
        },
        logging,
        ..Default::default()
    }))
}
