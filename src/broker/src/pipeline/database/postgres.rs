use std::{net::SocketAddr, time::Duration};

use anyhow::Result;
use futures::TryStreamExt;
use mcpbroker_common::{config::Secrets, model::sql};
use sqlx::{
    postgres::{PgConnectOptions, PgPoolOptions, PgSslMode},
    ConnectOptions, PgPool,
};

use super::{credential, driver_address, Database, DatabaseError, Rows};

pub(super) struct Postgres(PgPool);

impl Postgres {
    pub(super) fn new(
        database: &Database,
        secrets: &Secrets,
        local: Option<SocketAddr>,
    ) -> Result<Self> {
        let backend = &database.backend;
        let settings = &database.settings;
        let endpoint = &settings.endpoint;
        let auth = backend
            .database_auth()
            .ok_or(DatabaseError::Authentication)?;
        let username = auth
            .username
            .as_deref()
            .ok_or(DatabaseError::Authentication)?;
        let password = credential(backend, secrets)?.unwrap_or_default();
        let ssl_mode =
            if local.is_none() && database.dialect.tls_enabled(endpoint, backend.tls.as_ref()) {
                PgSslMode::VerifyFull
            } else {
                PgSslMode::Disable
            };
        let (host, port) = driver_address(endpoint, 5432, local)?;
        let search_path = backend.schema.as_ref().map_or_else(
            || "pg_catalog,public".into(),
            |name| format!("pg_catalog,\"{name}\""),
        );
        let mut options = PgConnectOptions::new_without_pgpass()
            .host(&host)
            .port(port)
            .username(username)
            .password(&password)
            .database(database.name())
            .ssl_mode(ssl_mode)
            .options([
                ("search_path", search_path.as_str()),
                ("default_transaction_read_only", "on"),
            ])
            .disable_statement_logging();
        if let Some(tls) = backend.tls.as_ref().filter(|_| local.is_none()) {
            if !tls.ca_cert.is_empty() {
                options = options.ssl_root_cert_from_pem(tls.ca_cert.as_bytes().to_vec());
            }
            if !tls.client_cert.is_empty() {
                options = options
                    .ssl_client_cert_from_pem(tls.client_cert.as_bytes())
                    .ssl_client_key_from_pem(
                        tls.client_key_pem(secrets)
                            .map_err(|_| DatabaseError::Authentication)?
                            .as_bytes(),
                    );
            }
        }
        Ok(Self(
            PgPoolOptions::new()
                .max_connections(settings.max_connections)
                .acquire_timeout(settings.connect_timeout)
                .idle_timeout(settings.idle_timeout)
                .connect_lazy_with(options),
        ))
    }

    pub(super) async fn execute(
        &self,
        query: &str,
        parameters: &[String],
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Vec<serde_json::Value>> {
        let query = sql::select_body(query, sql::DialectType::PostgreSQL)?;
        let statement = format!(
            "SELECT pg_catalog.row_to_json(broker_row)::text FROM (\n{query}\n) AS broker_row"
        );
        let mut transaction = self
            .0
            .begin()
            .await
            .map_err(|error| pg_error(error, DatabaseError::Connection))?;
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(|error| pg_error(error, DatabaseError::Query))?;
        sqlx::query("SELECT pg_catalog.set_config('statement_timeout', $1, true)")
            .bind(format!(
                "{}ms",
                timeout.as_millis().clamp(1, i32::MAX as u128)
            ))
            .execute(&mut *transaction)
            .await
            .map_err(|error| pg_error(error, DatabaseError::Query))?;
        let mut output = Rows::new(max_bytes);
        {
            let mut query = sqlx::query_scalar::<_, String>(&statement).persistent(false);
            for parameter in parameters {
                query = query.bind(parameter);
            }
            let mut stream = query.fetch(&mut *transaction);
            while let Some(row) = stream
                .try_next()
                .await
                .map_err(|error| pg_error(error, DatabaseError::Query))?
            {
                output.push(
                    serde_json::from_str(&row).map_err(|_| DatabaseError::Query)?,
                    row.len(),
                )?;
            }
        }
        transaction
            .commit()
            .await
            .map_err(|error| pg_error(error, DatabaseError::Query))?;
        output.finish()
    }
}

fn pg_error(error: sqlx::Error, fallback: DatabaseError) -> DatabaseError {
    if let Some(code) = error.as_database_error().and_then(|error| error.code()) {
        if code.starts_with("28") {
            return DatabaseError::Authentication;
        }
        if code == "57014" {
            return DatabaseError::Timeout;
        }
    }
    match error {
        sqlx::Error::PoolTimedOut => DatabaseError::Timeout,
        sqlx::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            DatabaseError::Timeout
        }
        sqlx::Error::Io(_) | sqlx::Error::Tls(_) | sqlx::Error::PoolClosed => {
            DatabaseError::Connection
        }
        _ => fallback,
    }
}
