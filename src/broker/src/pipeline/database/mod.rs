#[cfg(feature = "db-bigquery")]
mod bigquery;
#[cfg(feature = "db-clickhouse")]
mod clickhouse;
#[cfg(feature = "db-mongodb")]
mod mongo;
#[cfg(feature = "db-postgres")]
mod postgres;
mod relay;

use std::{collections::BTreeMap, net::SocketAddr, sync::Arc};

use anyhow::{ensure, Context, Result};
use cel_interpreter::Program;
use mcpbroker_common::{
    config::{HttpRoleConfig, Secrets},
    model::{
        database::{ConnectionSettings, DatabaseDialect},
        sql, Backend, BackendKind, ManifestSpec, Query, StepSpec,
    },
};
use serde_json::{json, Value};
use tokio::sync::{OnceCell, Semaphore};

use super::context::Scope;
type Policies = BTreeMap<String, Arc<Program>>;

pub(crate) struct DatabaseClient {
    backends: BTreeMap<String, Database>,
    sql_acls: Policies,
    max_bytes: usize,
    secrets: Secrets,
}

enum Driver {
    #[cfg(feature = "db-clickhouse")]
    ClickHouse(clickhouse::ClickHouse),
    #[cfg(feature = "db-postgres")]
    Postgres(postgres::Postgres),
    #[cfg(feature = "db-mongodb")]
    Mongo(mongo::Mongo),
    #[cfg(feature = "db-bigquery")]
    BigQuery(bigquery::BigQuery),
}

struct Database {
    dialect: DatabaseDialect,
    settings: ConnectionSettings,
    backend: Backend,
    driver: OnceCell<Driver>,
    relay: Option<relay::DatabaseRelay>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum DatabaseError {
    #[error("database connection failed")]
    Connection,
    #[error("database authentication failed")]
    Authentication,
    #[error("database operation timed out")]
    Timeout,
    #[error("database query failed")]
    Query,
}

impl DatabaseError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Connection => "database_connection_failed",
            Self::Authentication => "database_authentication_failed",
            Self::Timeout => "database_timeout",
            Self::Query => "database_query_failed",
        }
    }
}

impl Database {
    fn name(&self) -> &str {
        self.backend.database.as_deref().unwrap_or("default")
    }

    async fn driver(&self, secrets: &Secrets) -> Result<&Driver> {
        self.driver
            .get_or_try_init(|| async {
                let _ = &self.settings;
                let _ = secrets;
                let local = match &self.relay {
                    Some(relay) => {
                        Some(relay.local().await.map_err(|_| DatabaseError::Connection)?)
                    }
                    None => None,
                };
                let _ = local;
                match self.dialect {
                    #[cfg(feature = "db-clickhouse")]
                    DatabaseDialect::ClickHouse => Ok(Driver::ClickHouse(
                        clickhouse::ClickHouse::new(self, secrets, local)?,
                    )),
                    #[cfg(feature = "db-postgres")]
                    DatabaseDialect::Postgres => Ok(Driver::Postgres(postgres::Postgres::new(
                        self, secrets, local,
                    )?)),
                    #[cfg(feature = "db-mongodb")]
                    DatabaseDialect::Mongo => {
                        Ok(Driver::Mongo(mongo::Mongo::new(self, secrets, local)?))
                    }
                    #[cfg(feature = "db-bigquery")]
                    DatabaseDialect::BigQuery => {
                        Ok(Driver::BigQuery(bigquery::BigQuery::new(self, secrets)?))
                    }
                    #[allow(unreachable_patterns)]
                    dialect => {
                        dialect.require_enabled()?;
                        unreachable!("there is a driver for each enabled database dialect")
                    }
                }
            })
            .await
    }
}

#[cfg(any(
    feature = "db-postgres",
    feature = "db-mongodb",
    feature = "db-clickhouse"
))]
fn driver_address(
    endpoint: &reqwest::Url,
    port: u16,
    local: Option<SocketAddr>,
) -> Result<(String, u16)> {
    if let Some(local) = local {
        return Ok((local.ip().to_string(), local.port()));
    }
    Ok((
        endpoint
            .host_str()
            .ok_or(DatabaseError::Connection)?
            .trim_matches(['[', ']'])
            .into(),
        endpoint.port().unwrap_or(port),
    ))
}

#[cfg(any(
    feature = "db-postgres",
    feature = "db-mongodb",
    feature = "db-clickhouse",
    feature = "db-bigquery"
))]
fn credential(backend: &Backend, secrets: &Secrets) -> Result<Option<String>> {
    backend
        .database_auth()
        .and_then(|auth| auth.credential_ref())
        .map(|reference| {
            secrets
                .resolve(reference)
                .map_err(|_| DatabaseError::Authentication.into())
        })
        .transpose()
}

impl DatabaseClient {
    pub(crate) fn new(
        spec: &ManifestSpec,
        http: &HttpRoleConfig,
        secrets: &Secrets,
    ) -> Result<Self> {
        let backends = spec
            .backends
            .iter()
            .filter(|backend| backend.kind == BackendKind::Database)
            .map(|backend| {
                let dialect = backend.database_dialect()?;
                dialect.require_enabled()?;
                let settings = dialect.connection_settings(backend)?;
                let relay = spec
                    .tunnel_relay(backend)?
                    .map(|(_, peer)| {
                        relay::DatabaseRelay::new(backend, dialect, &settings, peer, secrets)
                    })
                    .transpose()?;
                Ok((
                    backend.name.clone(),
                    Database {
                        dialect,
                        settings,
                        backend: backend.clone(),
                        driver: OnceCell::new(),
                        relay,
                    },
                ))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            backends,
            sql_acls: spec
                .sql_acls
                .iter()
                .map(|acl| Ok((acl.name.clone(), Arc::new(acl.compile()?))))
                .collect::<Result<_>>()?,
            max_bytes: http.response_max_message_bytes,
            secrets: secrets.clone(),
        })
    }

    pub(super) async fn sql(
        &self,
        spec: &StepSpec,
        scope: &Scope<'_>,
        workers: &Arc<Semaphore>,
    ) -> Result<Value> {
        let backend = self
            .backends
            .get(&spec.backend_ref)
            .context("unknown database backend")?;
        let acl = self
            .sql_acls
            .get(&spec.sql_acl_ref)
            .context("unknown ACL")?
            .clone();
        let Some(Query::Text(query)) = &spec.query else {
            anyhow::bail!("SQL query is required")
        };
        let query = scope.reference(query)?;
        let query = query
            .as_str()
            .context("SQL query must resolve to a string")?
            .to_owned();
        let restrictions = spec.sql_restrictions();
        let parameters: Vec<String> = if spec.parameters.is_null() {
            Vec::new()
        } else {
            serde_json::from_value(scope.resolve(&spec.parameters)?)
                .context("PostgreSQL parameters must resolve to an array of strings")?
        };
        ensure!(
            parameters.len() <= 16
                && parameters
                    .iter()
                    .all(|value| value.len() <= 1024 && !value.contains('\0')),
            "PostgreSQL parameters exceed the supported count or size, or contain a NUL"
        );
        let (timeout, max_bytes) = spec.response_limits()?;
        let max_bytes = max_bytes.min(self.max_bytes);
        let database = backend.name().to_owned();
        let dialect = match backend.dialect {
            DatabaseDialect::ClickHouse => sql::DialectType::ClickHouse,
            DatabaseDialect::Postgres => sql::DialectType::PostgreSQL,
            DatabaseDialect::BigQuery => sql::DialectType::BigQuery,
            DatabaseDialect::Mongo => anyhow::bail!("sql requires a SQL database backend"),
        };
        tokio::time::timeout(timeout, async {
            let permit = workers.clone().acquire_owned().await?;
            let query = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                sql::authorize(&acl, &query, dialect, &database, &restrictions)?;
                Ok::<_, anyhow::Error>(query)
            })
            .await??;
            let _ = (&parameters, &query, max_bytes);
            let rows: Vec<Value> = match backend.driver(&self.secrets).await? {
                #[cfg(feature = "db-clickhouse")]
                Driver::ClickHouse(client) => client.execute(&query, max_bytes).await?,
                #[cfg(feature = "db-postgres")]
                Driver::Postgres(client) => {
                    client
                        .execute(&query, &parameters, timeout, max_bytes)
                        .await?
                }
                #[cfg(feature = "db-bigquery")]
                Driver::BigQuery(client) => client.execute(&query, max_bytes).await?,
                #[allow(unreachable_patterns)]
                _ => anyhow::bail!("sql requires a SQL database backend"),
            };
            Ok(result_rows(rows))
        })
        .await
        .map_err(|_| DatabaseError::Timeout)?
    }

    #[cfg(feature = "db-mongodb")]
    pub(super) async fn mongo(&self, spec: &StepSpec, scope: &Scope<'_>) -> Result<Value> {
        let backend = self
            .backends
            .get(&spec.backend_ref)
            .context("unknown database backend")?;
        let acl = self
            .sql_acls
            .get(&spec.sql_acl_ref)
            .context("unknown ACL")?;
        let input = match &spec.query {
            Some(Query::Text(reference)) => scope.reference(reference)?,
            Some(Query::Parameters(query)) => scope.resolve(&json!(query))?,
            None => anyhow::bail!("MongoDB query is required"),
        };
        let query: mcpbroker_common::model::mongo::MongoQuery =
            serde_json::from_value(input).context("invalid MongoDB query")?;
        let allowed = spec
            .allowed_collections
            .as_deref()
            .context("allowed_collections is required")?;
        query.authorize(acl, backend.name(), allowed)?;
        let (timeout, max_bytes) = spec.response_limits()?;
        tokio::time::timeout(timeout, async {
            let Driver::Mongo(client) = backend.driver(&self.secrets).await? else {
                anyhow::bail!("mongo requires a MongoDB backend")
            };
            let rows = client
                .execute(query, allowed, timeout, max_bytes.min(self.max_bytes))
                .await?;
            Ok(result_rows(rows))
        })
        .await
        .map_err(|_| DatabaseError::Timeout)?
    }

    #[cfg(not(feature = "db-mongodb"))]
    pub(super) async fn mongo(&self, _spec: &StepSpec, _scope: &Scope<'_>) -> Result<Value> {
        anyhow::bail!("MongoDB requires Cargo feature db-mongodb")
    }
}

fn result_rows(rows: Vec<Value>) -> Value {
    let row_count = rows.len();
    json!({"rows": rows, "rowCount": row_count})
}

#[cfg(any(
    feature = "db-postgres",
    feature = "db-mongodb",
    feature = "db-clickhouse",
    feature = "db-bigquery"
))]
struct Rows {
    values: Vec<Value>,
    bytes: usize,
    limit: usize,
}

#[cfg(any(
    feature = "db-postgres",
    feature = "db-mongodb",
    feature = "db-clickhouse",
    feature = "db-bigquery"
))]
impl Rows {
    fn new(limit: usize) -> Self {
        Self {
            values: Vec::new(),
            bytes: b"{\"rows\":[]}".len(),
            limit,
        }
    }

    fn push(&mut self, row: Value, encoded_bytes: usize) -> Result<()> {
        self.bytes = self
            .bytes
            .saturating_add(encoded_bytes + usize::from(!self.values.is_empty()));
        ensure!(
            self.bytes <= self.limit,
            "database response exceeds the configured size limit"
        );
        self.values.push(row);
        Ok(())
    }

    fn finish(self) -> Result<Vec<Value>> {
        ensure!(
            self.bytes
                .saturating_add(b",\"rowCount\":".len() + self.values.len().to_string().len())
                <= self.limit,
            "database response exceeds the configured size limit"
        );
        Ok(self.values)
    }
}
