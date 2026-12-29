use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::TransportKind;

use super::{
    Backend, BackendAuth, BackendKind, BackendPermissions, BackendTls, BackendTunnel, RelayTunnel,
    TunnelTls, TunnelTlsMode,
};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct BackendSpec {
    name: String,
    kind: BackendKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    api: Option<ApiSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<DatabaseSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tunnel: Option<TunnelSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tunnel_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tls: Option<TlsSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth: Option<BackendAuth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    via: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_max_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permissions: Option<BackendPermissions>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiSpec {
    endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    strip_meta: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    openapi_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    openapi: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enable_mcp_session_forward: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DatabaseSpec {
    dialect: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    schema: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_connections: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connect_timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idle_timeout: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TunnelSpec {
    #[serde(rename = "type", deserialize_with = "tunnel_kind")]
    kind: TransportKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    endpoint: String,
}

fn tunnel_kind<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<TransportKind, D::Error> {
    let value = String::deserialize(deserializer)?;
    match value.to_ascii_uppercase().as_str() {
        "FILE" => Ok(TransportKind::File),
        "CONNECT" => Ok(TransportKind::Connect),
        _ => Err(serde::de::Error::unknown_variant(
            &value,
            &["FILE", "CONNECT"],
        )),
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct TlsSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<TunnelTlsMode>,
    #[serde(skip_serializing_if = "String::is_empty")]
    psk_secret_env: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    ca_cert: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    client_cert: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    client_key_env: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    server_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cert_verify: Option<bool>,
}

impl TryFrom<BackendSpec> for Backend {
    type Error = anyhow::Error;

    fn try_from(spec: BackendSpec) -> Result<Self> {
        let kind = spec.kind;
        ensure!(
            spec.api.is_some() == (kind == BackendKind::Api),
            "api is required only for API backends"
        );
        ensure!(
            spec.database.is_some() == (kind == BackendKind::Database),
            "database is required only for database backends"
        );
        ensure!(
            spec.tunnel.is_some() == (kind == BackendKind::Relay),
            "tunnel is required only for relay backends"
        );
        ensure!(
            spec.endpoint.is_none() || kind == BackendKind::Command,
            "a top-level endpoint is reserved for CONNECT command backends"
        );
        let mut backend = Self {
            name: spec.name,
            kind,
            endpoint: spec.endpoint.unwrap_or_default(),
            auth: spec.auth,
            via: spec.via,
            timeout: spec.timeout,
            file_max_bytes: spec.file_max_bytes,
            permissions: spec.permissions,
            ..Self::default()
        };
        if let Some(api) = spec.api {
            backend.endpoint = api.endpoint;
            backend.strip_meta = api.strip_meta;
            backend.method = api.method;
            backend.path = api.path;
            backend.openapi_path = api.openapi_path;
            backend.openapi = api.openapi;
            backend.enable_mcp_session_forward = api.enable_mcp_session_forward;
        }
        if let Some(database) = spec.database {
            backend.dialect = Some(database.dialect);
            backend.endpoint = database.endpoint;
            backend.database = database.database;
            backend.schema = database.schema;
            backend.host = database.host;
            backend.port = database.port;
            backend.max_connections = database.max_connections;
            backend.connect_timeout = database.connect_timeout;
            backend.idle_timeout = database.idle_timeout;
        }
        if let Some(tunnel) = spec.tunnel {
            ensure!(
                spec.tunnel_ref.is_none(),
                "relay backends cannot configure tunnelRef"
            );
            let tls = spec.tls.context("relay backend requires tls.mode")?;
            ensure!(
                tls.server_name.is_empty(),
                "relay TLS verifies the configured endpoint hostname"
            );
            backend.tunnel = Some(BackendTunnel::Relay(RelayTunnel {
                kind: tunnel.kind,
                endpoint: tunnel.endpoint,
                tls: TunnelTls {
                    mode: tls.mode.context("relay backend requires tls.mode")?,
                    verify: tls.cert_verify,
                    psk_secret_env: tls.psk_secret_env,
                    ca_cert: tls.ca_cert,
                    client_cert: tls.client_cert,
                    client_key_env: tls.client_key_env,
                },
            }));
        } else {
            backend.tunnel = spec.tunnel_ref.map(BackendTunnel::Reference);
            backend.tls = spec.tls.map(BackendTls::try_from).transpose()?;
        }
        Ok(backend)
    }
}

impl From<Backend> for BackendSpec {
    fn from(backend: Backend) -> Self {
        let mut spec = Self {
            name: backend.name,
            kind: backend.kind,
            api: None,
            database: None,
            endpoint: None,
            tunnel: None,
            tunnel_ref: None,
            tls: backend.tls.map(TlsSpec::from),
            auth: backend.auth,
            via: backend.via,
            timeout: backend.timeout,
            file_max_bytes: backend.file_max_bytes,
            permissions: backend.permissions,
        };
        match spec.kind {
            BackendKind::Api => {
                spec.api = Some(ApiSpec {
                    endpoint: backend.endpoint,
                    strip_meta: backend.strip_meta,
                    method: backend.method,
                    path: backend.path,
                    openapi_path: backend.openapi_path,
                    openapi: backend.openapi,
                    enable_mcp_session_forward: backend.enable_mcp_session_forward,
                })
            }
            BackendKind::Database => {
                spec.database = Some(DatabaseSpec {
                    dialect: backend.dialect.unwrap_or_default(),
                    endpoint: backend.endpoint,
                    database: backend.database,
                    schema: backend.schema,
                    host: backend.host,
                    port: backend.port,
                    max_connections: backend.max_connections,
                    connect_timeout: backend.connect_timeout,
                    idle_timeout: backend.idle_timeout,
                })
            }
            BackendKind::Command => {
                spec.endpoint = (!backend.endpoint.is_empty()).then_some(backend.endpoint)
            }
            BackendKind::Relay => {}
        }
        match backend.tunnel {
            Some(BackendTunnel::Reference(name)) => spec.tunnel_ref = Some(name),
            Some(BackendTunnel::Relay(tunnel)) => {
                spec.tunnel = Some(TunnelSpec {
                    kind: tunnel.kind,
                    endpoint: tunnel.endpoint,
                });
                spec.tls = Some(TlsSpec {
                    mode: Some(tunnel.tls.mode),
                    cert_verify: tunnel.tls.verify,
                    psk_secret_env: tunnel.tls.psk_secret_env,
                    ca_cert: tunnel.tls.ca_cert,
                    client_cert: tunnel.tls.client_cert,
                    client_key_env: tunnel.tls.client_key_env,
                    ..TlsSpec::default()
                });
            }
            None => {}
        }
        spec
    }
}

impl TryFrom<TlsSpec> for BackendTls {
    type Error = anyhow::Error;

    fn try_from(tls: TlsSpec) -> Result<Self> {
        use TunnelTlsMode::{Mtls, Psk, Tls};
        ensure!(
            tls.client_key_env.is_empty() || super::tunnel::is_credential_env(&tls.client_key_env),
            "clientKeyEnv must name a credential environment variable"
        );
        ensure!(
            tls.mode != Some(Psk) && tls.psk_secret_env.is_empty(),
            "PSK is only supported by FILE relay backends"
        );
        ensure!(
            tls.mode != Some(Mtls)
                || (!tls.client_cert.is_empty() && !tls.client_key_env.is_empty()),
            "MTLS requires clientCert and clientKeyEnv"
        );
        Ok(Self {
            enabled: tls.mode.map(|mode| matches!(mode, Tls | Mtls)),
            verify: tls.cert_verify.unwrap_or(true),
            ca_cert: tls.ca_cert,
            client_cert: tls.client_cert,
            client_key: tls.client_key_env,
            server_name: tls.server_name,
        })
    }
}

impl From<BackendTls> for TlsSpec {
    fn from(tls: BackendTls) -> Self {
        use TunnelTlsMode::{Mtls, Tls};
        Self {
            mode: tls.enabled.map(|enabled| {
                if !enabled {
                    TunnelTlsMode::None
                } else if tls.client_cert.is_empty() {
                    Tls
                } else {
                    Mtls
                }
            }),
            cert_verify: Some(tls.verify),
            ca_cert: tls.ca_cert,
            client_cert: tls.client_cert,
            client_key_env: tls.client_key,
            server_name: tls.server_name,
            ..Self::default()
        }
    }
}

pub(super) mod http_auth {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::model::{StaticAuth, UpstreamAuth, UpstreamOidc};

    #[derive(Default, Deserialize, Serialize)]
    #[serde(default, rename_all = "camelCase", deny_unknown_fields)]
    struct HttpAuth {
        #[serde(with = "Oidc")]
        oidc: UpstreamOidc,
        #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
        static_auth: Option<Static>,
    }

    #[derive(Default, Deserialize, Serialize)]
    #[serde(default, rename_all = "camelCase", deny_unknown_fields)]
    struct Static {
        #[serde(skip_serializing_if = "Option::is_none")]
        token_env: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        header: Option<String>,
    }

    #[derive(Default, Deserialize, Serialize)]
    #[serde(
        remote = "UpstreamOidc",
        default,
        rename_all = "camelCase",
        deny_unknown_fields
    )]
    struct Oidc {
        enabled: bool,
        discovery_url: String,
        client_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        client_secret_env: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        client_secret_file: Option<String>,
        scopes: String,
    }

    pub(in crate::model) fn serialize<S: Serializer>(
        value: &UpstreamAuth,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let configured = &value.static_auth;
        if configured.web_token_file.is_some()
            || configured.cookie_token_env.is_some()
            || configured.cookie_token_file.is_some()
        {
            return Err(serde::ser::Error::custom(
                "VMS static auth accepts tokenEnv and header",
            ));
        }
        let static_auth = Static {
            token_env: value
                .env
                .clone()
                .or_else(|| configured.web_token_env.clone()),
            header: value.header.clone(),
        };
        let has_static = static_auth.token_env.is_some() || static_auth.header.is_some();
        HttpAuth {
            oidc: value.oidc.clone(),
            static_auth: has_static.then_some(static_auth),
        }
        .serialize(serializer)
    }

    pub(in crate::model) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<UpstreamAuth, D::Error> {
        let HttpAuth { oidc, static_auth } = HttpAuth::deserialize(deserializer)?;
        let credentials = static_auth.unwrap_or_default();
        Ok(UpstreamAuth {
            oidc,
            header: credentials.header,
            env: credentials.token_env,
            static_auth: StaticAuth::default(),
        })
    }
}
