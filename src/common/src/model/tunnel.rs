use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Url;
use ring::hmac;
use serde::{Deserialize, Serialize};

use crate::config::{Secrets, TransportKind};

pub const DEFAULT_FILE_TUNNEL_ENDPOINT: &str = "file:///var/run/mcpbroker/relay/file_q";
pub const DEFAULT_FILE_TUNNEL_PATH: &str = "/var/run/mcpbroker/relay/file_q";
pub const FILE_TUNNEL_ENDPOINT_HEADER: &str = "x-mcpbroker-file-endpoint";
pub const FILE_TUNNEL_MODE_HEADER: &str = "x-mcpbroker-file-mode";
pub const FILE_TUNNEL_PSK_HEADER: &str = "x-mcpbroker-file-psk-tag";
pub const FILE_BRIDGE_SOCKET: &str = "bridge.sock";

const FILE_PSK_CONTEXT: &[u8] = b"mcpbroker relay file queue key confirmation";

#[derive(Clone)]
pub struct FilePsk(hmac::Key);

impl FilePsk {
    pub fn new(key: &str) -> Result<Self> {
        let key = key.trim_end_matches(['\r', '\n']);
        ensure!(!key.is_empty(), "FILE tunnel PSK is empty");
        Ok(Self(hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes())))
    }

    fn header(&self) -> Result<HeaderValue> {
        let mut header =
            HeaderValue::from_str(&URL_SAFE_NO_PAD.encode(hmac::sign(&self.0, FILE_PSK_CONTEXT)))?;
        header.set_sensitive(true);
        Ok(header)
    }

    pub fn confirms(&self, header: &HeaderValue) -> bool {
        URL_SAFE_NO_PAD
            .decode(header.as_bytes())
            .is_ok_and(|tag| hmac::verify(&self.0, FILE_PSK_CONTEXT, &tag).is_ok())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum BackendTunnel {
    Reference(String),
    Relay(RelayTunnel),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RelayTunnel {
    #[serde(rename = "type")]
    pub kind: TransportKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    pub tls: TunnelTls,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelTls {
    pub mode: TunnelTlsMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub psk_secret_env: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ca_cert: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_cert: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_key_env: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TunnelTlsMode {
    None,
    Psk,
    Tls,
    Mtls,
}

impl RelayTunnel {
    fn file_headers(&self, secrets: &Secrets) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        let endpoint = Url::parse(self.endpoint())?;
        if endpoint.scheme() == "file" {
            headers.insert(
                FILE_TUNNEL_ENDPOINT_HEADER,
                HeaderValue::from_str(endpoint.as_str())?,
            );
        }
        headers.insert(
            FILE_TUNNEL_MODE_HEADER,
            HeaderValue::from_static(self.tls.mode.as_str()),
        );
        if self.tls.mode == TunnelTlsMode::Psk {
            headers.insert(
                FILE_TUNNEL_PSK_HEADER,
                FilePsk::new(&secrets.resolve(&self.tls.psk_secret_env)?)?.header()?,
            );
        }
        Ok(headers)
    }

    pub fn file_socket(&self) -> Result<Option<PathBuf>> {
        let endpoint = Url::parse(self.endpoint())?;
        if self.kind != TransportKind::File || endpoint.scheme() != "file" {
            return Ok(None);
        }
        let path = endpoint
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("FILE endpoint requires an absolute local path"))?;
        Ok(Some(path.join(FILE_BRIDGE_SOCKET)))
    }

    pub fn file_client(
        &self,
        builder: reqwest::ClientBuilder,
        secrets: &Secrets,
    ) -> Result<reqwest::ClientBuilder> {
        let builder = builder
            .no_proxy()
            .default_headers(self.file_headers(secrets)?);
        if let Some(socket) = self.file_socket()? {
            #[cfg(unix)]
            return Ok(builder.unix_socket(socket));
            #[cfg(not(unix))]
            {
                let _ = socket;
                anyhow::bail!("a local FILE Bridge socket requires Unix; use its HTTP endpoint");
            }
        }
        Ok(builder)
    }

    pub fn endpoint(&self) -> &str {
        if self.kind == TransportKind::File && self.endpoint.is_empty() {
            DEFAULT_FILE_TUNNEL_ENDPOINT
        } else {
            &self.endpoint
        }
    }

    pub fn validate(&self) -> Result<()> {
        use TunnelTlsMode::{Mtls, None, Psk, Tls};

        let mode = self.tls.mode;
        ensure!(
            self.tls.verify != Some(false),
            "relay TLS certificate verification is required"
        );
        let endpoint = Url::parse(self.endpoint()).context("invalid tunnel endpoint URI")?;
        ensure!(
            endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none(),
            "tunnel endpoint cannot contain credentials, a query, or a fragment"
        );
        match self.kind {
            TransportKind::File => {
                ensure!(
                    matches!(mode, None | Psk),
                    "FILE tunnel TLS mode must be NONE or PSK"
                );
                match endpoint.scheme() {
                    "file" => ensure!(
                        endpoint.host_str().is_none()
                            && endpoint.path().starts_with('/')
                            && endpoint.path().len() > 1,
                        "FILE tunnel endpoint requires an absolute local mailbox URI"
                    ),
                    "http" | "https" => ensure!(
                        endpoint.host_str().is_some(),
                        "FILE Bridge endpoint requires a host"
                    ),
                    _ => anyhow::bail!("FILE endpoint must be a mailbox URI or an HTTP Bridge URL"),
                }
            }
            TransportKind::Connect => {
                ensure!(
                    matches!(mode, None | Tls | Mtls),
                    "CONNECT tunnel TLS mode must be NONE, TLS, or MTLS"
                );
                let scheme = if mode == None { "http" } else { "https" };
                ensure!(
                    endpoint.scheme() == scheme && endpoint.host_str().is_some(),
                    "CONNECT tunnel endpoint must use {scheme} for {mode:?} mode"
                );
            }
        }
        self.tls.validate()
    }
}

impl<'de> Deserialize<'de> for TunnelTlsMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?
            .to_ascii_uppercase()
            .as_str()
        {
            "NONE" => Ok(Self::None),
            "PSK" => Ok(Self::Psk),
            "TLS" => Ok(Self::Tls),
            "MTLS" => Ok(Self::Mtls),
            _ => Err(serde::de::Error::custom("expected NONE, PSK, TLS, or MTLS")),
        }
    }
}

impl TunnelTlsMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Psk => "PSK",
            Self::Tls => "TLS",
            Self::Mtls => "MTLS",
        }
    }
}

impl TunnelTls {
    fn validate(&self) -> Result<()> {
        use TunnelTlsMode::{Mtls, Psk, Tls};

        ensure!(
            self.mode == Psk || self.psk_secret_env.is_empty(),
            "pskSecretEnv requires PSK mode"
        );
        if self.mode == Psk {
            ensure!(
                self.psk_secret_env.len() <= 128
                    && self
                        .psk_secret_env
                        .bytes()
                        .enumerate()
                        .all(|(index, byte)| {
                            byte.is_ascii_uppercase()
                                || byte == b'_'
                                || (index > 0 && byte.is_ascii_digit())
                        })
                    && !self.psk_secret_env.is_empty(),
                "PSK mode requires pskSecretEnv naming a credential variable"
            );
        }
        ensure!(
            if self.mode == Mtls {
                is_credential_env(&self.client_key_env)
            } else {
                self.client_key_env.is_empty()
            },
            "MTLS requires clientKeyEnv naming a credential environment variable"
        );
        for (name, path, required) in [
            ("ca_cert", &self.ca_cert, matches!(self.mode, Tls | Mtls)),
            ("client_cert", &self.client_cert, self.mode == Mtls),
        ] {
            if required {
                ensure!(
                    !path.trim().is_empty() && !path.contains(['\0', '\n', '\r']),
                    "{name} must be a certificate or key path in {:?} mode",
                    self.mode
                );
            } else {
                ensure!(
                    path.is_empty(),
                    "{name} cannot be set in {:?} mode",
                    self.mode
                );
            }
        }
        Ok(())
    }
}

pub(super) fn is_credential_env(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphabetic() || byte == b'_' || (index > 0 && byte.is_ascii_digit())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_key_confirmation_uses_the_resolved_secret() {
        let tunnel = RelayTunnel {
            kind: TransportKind::File,
            endpoint: "file:///workspace/mailbox".into(),
            tls: TunnelTls {
                mode: TunnelTlsMode::Psk,
                verify: None,
                psk_secret_env: "RELAY_PSK".into(),
                ca_cert: String::new(),
                client_cert: String::new(),
                client_key_env: String::new(),
            },
        };
        let empty = Secrets::from_environment(Default::default());
        assert!(tunnel.file_headers(&empty).is_err());
        let secrets =
            Secrets::from_environment([("RELAY_PSK".into(), "fixture only".into())].into());
        let headers = tunnel.file_headers(&secrets).unwrap();
        let confirmation = &headers[FILE_TUNNEL_PSK_HEADER];
        assert!(confirmation.is_sensitive());
        assert!(FilePsk::new("fixture only").unwrap().confirms(confirmation));
        assert!(!FilePsk::new("different fixture")
            .unwrap()
            .confirms(confirmation));
    }
}
