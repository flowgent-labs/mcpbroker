use std::{net::IpAddr, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use reqwest::Url;

use super::{Backend, BackendTls, DatabaseAuthMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseDialect {
    Postgres,
    Mongo,
    ClickHouse,
    BigQuery,
}

pub struct ConnectionSettings {
    pub endpoint: Url,
    pub max_connections: u32,
    pub connect_timeout: Duration,
    pub idle_timeout: Duration,
}

impl DatabaseDialect {
    pub fn parse(name: &str) -> Result<Self> {
        match name.to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" => Ok(Self::Postgres),
            "mongo" | "mongodb" => Ok(Self::Mongo),
            "clickhouse" => Ok(Self::ClickHouse),
            "bigquery" => Ok(Self::BigQuery),
            _ => bail!("unsupported database dialect {name:?}"),
        }
    }

    pub fn require_enabled(self) -> Result<()> {
        let (enabled, name, feature) = match self {
            Self::Postgres => (cfg!(feature = "db-postgres"), "postgres", "db-postgres"),
            Self::Mongo => (cfg!(feature = "db-mongodb"), "mongodb", "db-mongodb"),
            Self::ClickHouse => (
                cfg!(feature = "db-clickhouse"),
                "clickhouse",
                "db-clickhouse",
            ),
            Self::BigQuery => (cfg!(feature = "db-bigquery"), "bigquery", "db-bigquery"),
        };
        ensure!(
            enabled,
            "database dialect {name} requires Cargo feature {feature}"
        );
        Ok(())
    }

    pub fn endpoint(self, backend: &Backend) -> Result<Url> {
        if !backend.endpoint.is_empty() {
            ensure!(
                backend.host.is_none() && backend.port.is_none(),
                "database backend must choose endpoint or host/port"
            );
            let endpoint = Url::parse(&backend.endpoint).context("invalid database endpoint")?;
            self.validate_endpoint(&endpoint, backend)?;
            return Ok(endpoint);
        }
        if self == Self::BigQuery {
            ensure!(
                backend.host.is_none() && backend.port.is_none(),
                "BigQuery uses endpoint"
            );
            return Ok(Url::parse("https://bigquery.googleapis.com")?);
        }
        let host = backend
            .host
            .as_deref()
            .context("database backend requires endpoint or host")?;
        let scheme = match self {
            Self::Postgres => "postgres",
            Self::Mongo => "mongodb",
            Self::ClickHouse if backend.tls.as_ref().and_then(|tls| tls.enabled) != Some(false) => {
                "tcps"
            }
            Self::ClickHouse => "tcp",
            Self::BigQuery => unreachable!(),
        };
        let mut endpoint = Url::parse(&format!("{scheme}://localhost"))?;
        let ip = host.trim_matches(['[', ']']).parse::<IpAddr>();
        if let Ok(ip) = ip {
            endpoint
                .set_ip_host(ip)
                .map_err(|_| anyhow::anyhow!("invalid database host"))?;
        } else {
            endpoint
                .set_host(Some(host))
                .context("invalid database host")?;
        }
        if let Some(port) = backend.port {
            endpoint
                .set_port(Some(port))
                .map_err(|_| anyhow::anyhow!("invalid database port"))?;
        }
        self.validate_endpoint(&endpoint, backend)?;
        Ok(endpoint)
    }

    fn validate_endpoint(self, endpoint: &Url, backend: &Backend) -> Result<()> {
        let scheme = endpoint.scheme();
        let anonymous = backend
            .database_auth()
            .is_some_and(|auth| auth.mode == DatabaseAuthMode::Anonymous);
        if self == Self::BigQuery && anonymous {
            ensure!(
                endpoint.host_str().is_some_and(|host| host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|host| host.is_loopback())),
                "anonymous BigQuery endpoints must use a loopback address"
            );
        }
        ensure!(
            match self {
                Self::Postgres => matches!(scheme, "postgres" | "postgresql"),
                Self::Mongo => scheme == "mongodb",
                Self::ClickHouse => matches!(scheme, "tcp" | "tcps"),
                Self::BigQuery => scheme == "https" || (anonymous && scheme == "http"),
            },
            "database endpoint scheme does not match its dialect (ClickHouse native uses tcp:// or tcps://)"
        );
        ensure!(
            endpoint.host_str().is_some_and(valid_host)
                && endpoint.port() != Some(0)
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.fragment().is_none()
                && endpoint.query().is_none()
                && matches!(endpoint.path(), "" | "/"),
            "database endpoint requires one host and no credentials, path, query, or fragment"
        );
        Ok(())
    }

    pub fn tls_enabled(self, endpoint: &Url, tls: Option<&BackendTls>) -> bool {
        match self {
            Self::ClickHouse => endpoint.scheme() == "tcps",
            Self::BigQuery => endpoint.scheme() == "https",
            _ => tls.and_then(|tls| tls.enabled).unwrap_or(true),
        }
    }

    pub fn connection_settings(self, backend: &Backend) -> Result<ConnectionSettings> {
        let max_connections = backend.max_connections.unwrap_or(8);
        ensure!(
            max_connections > 0,
            "database max_connections must be positive"
        );
        Ok(ConnectionSettings {
            endpoint: self.endpoint(backend)?,
            max_connections,
            connect_timeout: duration(backend.connect_timeout.as_deref(), 10, "connect_timeout")?,
            idle_timeout: duration(backend.idle_timeout.as_deref(), 300, "idle_timeout")?,
        })
    }

    pub(super) fn validate(self, backend: &Backend) -> Result<()> {
        self.require_enabled()?;
        let settings = self.connection_settings(backend)?;
        let tls_enabled = self.tls_enabled(&settings.endpoint, backend.tls.as_ref());
        if let Some(tls) = &backend.tls {
            tls.validate_transport(&settings.endpoint, tls_enabled)?;
            ensure!(self != Self::ClickHouse || (tls.client_cert.is_empty() && tls.ca_cert.is_empty()),
                "the ClickHouse native driver requires its built-in TLS trust and does not support client certificates");
            ensure!(
                self != Self::BigQuery || !tls.customized(),
                "BigQuery TLS uses the SDK trust configuration"
            );
        }
        ensure!(
            self == Self::ClickHouse || backend.database.is_some(),
            "database name is required (use the billing project for BigQuery)"
        );
        if let Some(database) = &backend.database {
            ensure!(
                !database.trim().is_empty() && !database.contains('\0'),
                "invalid database name"
            );
            if matches!(self, Self::Mongo | Self::BigQuery) {
                ensure!(
                    database
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)),
                    "invalid database name"
                );
            }
        }
        if let Some(schema) = &backend.schema {
            ensure!(
                self == Self::Postgres,
                "database.schema is supported by PostgreSQL"
            );
            ensure!(
                schema.len() <= 63
                    && schema.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && schema
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
                "database.schema must be a PostgreSQL identifier"
            );
        }
        let Some(auth) = backend.database_auth() else {
            ensure!(self != Self::Postgres, "PostgreSQL requires database auth");
            return Ok(());
        };
        let username = auth.username.as_deref();
        ensure!(
            username.is_none_or(|name| !name.trim().is_empty() && !name.contains('\0')),
            "invalid database auth username"
        );
        ensure!(
            auth.password_ref.is_none() || auth.secret_ref.is_none(),
            "database auth accepts one credential reference"
        );
        if let Some(reference) = auth.credential_ref() {
            ensure!(
                !reference.is_empty()
                    && !matches!(reference, "." | "..")
                    && reference
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
                "invalid database credential reference"
            );
        }
        match (self, auth.mode) {
            (Self::Postgres | Self::Mongo | Self::ClickHouse, DatabaseAuthMode::Password)
            | (Self::Mongo, DatabaseAuthMode::Scram) => {
                ensure!(
                    username.is_some() && auth.credential_ref().is_some(),
                    "database password or SCRAM auth requires username and a credential reference"
                );
            }
            (Self::Postgres | Self::Mongo, DatabaseAuthMode::Mtls) => {
                ensure!(
                    tls_enabled
                        && backend
                            .tls
                            .as_ref()
                            .is_some_and(|tls| !tls.client_cert.is_empty())
                        && auth.credential_ref().is_none(),
                    "database mTLS requires a TLS client certificate and key"
                );
                ensure!(
                    self == Self::Mongo || username.is_some(),
                    "database mTLS requires username"
                );
            }
            (Self::BigQuery, DatabaseAuthMode::ServiceAccount) => {
                ensure!(
                    username.is_none() && auth.secret_ref.is_some(),
                    "BigQuery service account auth requires a JSON credential in secretRef"
                );
            }
            (Self::BigQuery, DatabaseAuthMode::Adc | DatabaseAuthMode::Anonymous) => {
                ensure!(
                    username.is_none() && auth.credential_ref().is_none(),
                    "BigQuery ADC or anonymous auth does not accept credential fields"
                );
                if auth.mode == DatabaseAuthMode::Anonymous {
                    ensure!(
                        !backend.endpoint.is_empty(),
                        "anonymous BigQuery requires a loopback endpoint"
                    );
                }
            }
            _ => bail!("database auth mode is unsupported for this dialect"),
        }
        Ok(())
    }
}

fn duration(value: Option<&str>, default_seconds: u64, name: &str) -> Result<Duration> {
    let value = value
        .map(humantime::parse_duration)
        .transpose()?
        .unwrap_or(Duration::from_secs(default_seconds));
    ensure!(!value.is_zero(), "database {name} must be positive");
    Ok(value)
}

fn valid_host(host: &str) -> bool {
    host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok()
        || (!host.is_empty()
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte)))
}
