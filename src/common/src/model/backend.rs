use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use super::{url, Upstream, UpstreamAuth};
use crate::config::{CommandPermissions, TransportKind};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    pub name: String,
    pub kind: BackendKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_connections: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_timeout: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openapi_path: Option<std::path::PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openapi: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls: Option<BackendTls>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strip_meta: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<BackendAuth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_mcp_session_forward: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_protocol: Option<TransportKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_max_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<BackendPermissions>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    #[default]
    Api,
    Database,
    Relay,
    Command,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum BackendAuth {
    Database(DatabaseAuth),
    Http(UpstreamAuth),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseAuth {
    pub mode: DatabaseAuthMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_env: Option<String>,
    #[serde(
        rename = "secretRef",
        alias = "secret_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_ref: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseAuthMode {
    Password,
    Mtls,
    Scram,
    Adc,
    ServiceAccount,
    Anonymous,
}

impl DatabaseAuth {
    pub fn credential_ref(&self) -> Option<&str> {
        self.password_env.as_deref().or(self.secret_ref.as_deref())
    }
}

impl Backend {
    pub fn database_dialect(&self) -> Result<super::database::DatabaseDialect> {
        super::database::DatabaseDialect::parse(
            self.dialect
                .as_deref()
                .context("database backend requires dialect")?,
        )
    }

    pub fn http_auth(&self) -> Option<&UpstreamAuth> {
        match &self.auth {
            Some(BackendAuth::Http(auth)) => Some(auth),
            _ => None,
        }
    }

    pub fn database_auth(&self) -> Option<&DatabaseAuth> {
        match &self.auth {
            Some(BackendAuth::Database(auth)) => Some(auth),
            _ => None,
        }
    }

    pub fn uses_connect(&self) -> bool {
        self.relay_protocol.unwrap_or_default() == TransportKind::Connect
    }

    pub fn relay_name(&self) -> Option<&str> {
        self.transport.as_deref().filter(|name| *name != "local")
    }

    pub fn upstream(&self) -> Result<Upstream> {
        url(&self.endpoint)?;
        let auth = self.http_auth().cloned().unwrap_or_default();
        if let Some(name) = &auth.header {
            let header = reqwest::header::HeaderName::from_bytes(name.as_bytes())?;
            ensure!(
                !matches!(
                    header.as_str(),
                    "host"
                        | "content-type"
                        | "content-length"
                        | "accept"
                        | "connection"
                        | "transfer-encoding"
                        | "proxy-authorization"
                        | "mcp-session-id"
                        | "mcp-protocol-version"
                ),
                "backend authentication header conflicts with the transport"
            );
        }
        Ok(Upstream {
            endpoint: self.endpoint.clone(),
            enable_mcp_session_forward: self.enable_mcp_session_forward.unwrap_or(true),
            auth,
        })
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackendPermissions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_envs: Option<Vec<String>>,
    pub allow: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
}

impl From<BackendPermissions> for CommandPermissions {
    fn from(value: BackendPermissions) -> Self {
        Self {
            prefix_envs: value.prefix_envs,
            allow: value.allow,
            deny: value.deny,
            ..Self::default()
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackendTls {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub verify: bool,
    pub ca_cert: String,
    pub client_cert: String,
    pub client_key: String,
    pub server_name: String,
}

impl Default for BackendTls {
    fn default() -> Self {
        Self {
            enabled: None,
            verify: true,
            ca_cert: String::new(),
            client_cert: String::new(),
            client_key: String::new(),
            server_name: String::new(),
        }
    }
}

impl BackendTls {
    pub fn customized(&self) -> bool {
        !self.ca_cert.is_empty()
            || !self.client_cert.is_empty()
            || !self.client_key.is_empty()
            || !self.server_name.is_empty()
    }

    pub fn validate(&self, endpoint: &reqwest::Url) -> Result<()> {
        self.validate_transport(endpoint, endpoint.scheme() == "https")
    }

    pub(super) fn validate_transport(&self, endpoint: &reqwest::Url, tls: bool) -> Result<()> {
        ensure!(
            self.verify,
            "backend TLS certificate verification is required"
        );
        ensure!(
            self.enabled.is_none_or(|enabled| enabled == tls) && (tls || !self.customized()),
            "backend TLS settings must match the endpoint scheme"
        );
        ensure!(
            self.client_cert.is_empty() == self.client_key.is_empty(),
            "backend TLS requires both client_cert and client_key"
        );
        if !self.server_name.is_empty() {
            ensure!(
                endpoint.host_str().is_some_and(|host| host
                    .trim_matches(['[', ']'])
                    .eq_ignore_ascii_case(&self.server_name)),
                "backend TLS server_name must match the endpoint hostname"
            );
        }
        if !self.ca_cert.is_empty() {
            ensure!(
                !reqwest::Certificate::from_pem_bundle(self.ca_cert.as_bytes())
                    .context("invalid backend TLS ca_cert")?
                    .is_empty(),
                "backend TLS ca_cert must contain at least one PEM certificate"
            );
        }
        if !self.client_cert.is_empty() {
            ensure!(
                !reqwest::Certificate::from_pem_bundle(self.client_cert.as_bytes())?.is_empty(),
                "backend TLS client_cert must contain a PEM certificate"
            );
            if let Some(name) = self.client_key_env() {
                ensure!(
                    name.bytes().enumerate().all(|(i, byte)| {
                        byte == b'_'
                            || byte.is_ascii_alphabetic()
                            || i != 0 && byte.is_ascii_digit()
                    }),
                    "backend TLS client_key must be a PEM private key or environment variable name"
                );
            } else {
                self.identity()?;
            }
        }
        Ok(())
    }

    pub fn configure(&self, mut builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
        ensure!(
            self.verify,
            "backend TLS certificate verification is required"
        );
        if !self.ca_cert.is_empty() {
            for certificate in reqwest::Certificate::from_pem_bundle(self.ca_cert.as_bytes())? {
                builder = builder.add_root_certificate(certificate);
            }
        }
        if !self.client_cert.is_empty() {
            builder = builder.identity(self.identity()?);
        }
        Ok(builder)
    }

    fn identity(&self) -> Result<reqwest::Identity> {
        let pem = format!(
            "{}
{}",
            self.client_cert,
            self.client_key_pem()?
        );
        reqwest::Identity::from_pem(pem.as_bytes()).context("invalid backend TLS client identity")
    }

    pub fn client_key_pem(&self) -> Result<std::borrow::Cow<'_, str>> {
        match self.client_key_env() {
            Some(name) => Ok(std::env::var(name)
                .with_context(|| format!("read backend TLS client key {name}"))?
                .into()),
            None => Ok(self.client_key.as_str().into()),
        }
    }

    pub fn client_key_env(&self) -> Option<&str> {
        let key = self.client_key.trim();
        (!key.is_empty() && !key.starts_with("-----BEGIN ")).then_some(key)
    }
}

pub fn validate_backend_name(name: &str) -> Result<()> {
    validate_namespace(name, RELAY_NAMESPACE_SEPARATOR)?;
    ensure!(name != "local", "local is reserved for direct transport");
    ensure!(
        !name.ends_with("relay-proxy"),
        "backend {name} was renamed to relay-bridge"
    );
    Ok(())
}

pub const RELAY_NAMESPACE_SEPARATOR: &str = "__";

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum NamespaceSeparator {
    #[serde(rename = "_")]
    Single,
    #[default]
    #[serde(rename = "__")]
    Double,
}

impl NamespaceSeparator {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "_",
            Self::Double => RELAY_NAMESPACE_SEPARATOR,
        }
    }
}

pub fn relay_tool_name(
    separator: NamespaceSeparator,
    hops: &[String],
    backend: &str,
    tool: &str,
) -> String {
    hops.iter()
        .map(String::as_str)
        .chain([backend, tool])
        .collect::<Vec<_>>()
        .join(separator.as_str())
}

pub fn validate_namespace(name: &str, separator: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && !name.contains(separator)
            && !name.ends_with('_')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)),
        "invalid backend namespace {name} (expected at most 128 ASCII characters)"
    );
    Ok(())
}
