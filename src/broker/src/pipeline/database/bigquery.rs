use std::time::{Duration, Instant};

use anyhow::Result;
use google_cloud_auth::credentials::{anonymous::Builder as Anonymous, service_account};
use google_cloud_bigquery::{
    client::BigQuery as Client,
    error::{QueryError, RowError},
};
use mcpbroker_common::{
    config::Secrets,
    model::{sql, DatabaseAuthMode},
};
use serde_json::Value;
use tokio::sync::{Mutex, Semaphore};

use super::{credential, Database, DatabaseError, Rows};

pub(super) struct BigQuery {
    client: Mutex<Option<(Instant, Client)>>,
    permits: Semaphore,
    connect_timeout: Duration,
    idle_timeout: Duration,
    project: String,
    endpoint: String,
    auth: Auth,
}

enum Auth {
    ApplicationDefault,
    ServiceAccount(String),
    Anonymous,
}

impl BigQuery {
    pub(super) fn new(database: &Database, secrets: &Secrets) -> Result<Self> {
        let auth = match database.backend.database_auth().map(|auth| auth.mode) {
            Some(DatabaseAuthMode::ServiceAccount) => Auth::ServiceAccount(
                credential(&database.backend, secrets)?.ok_or(DatabaseError::Authentication)?,
            ),
            Some(DatabaseAuthMode::Anonymous) => Auth::Anonymous,
            _ => Auth::ApplicationDefault,
        };
        let settings = &database.settings;
        Ok(Self {
            client: Mutex::new(None),
            permits: Semaphore::new(settings.max_connections as usize),
            connect_timeout: settings.connect_timeout,
            idle_timeout: settings.idle_timeout,
            project: database.name().into(),
            endpoint: settings.endpoint.as_str().trim_end_matches('/').into(),
            auth,
        })
    }

    async fn client(&self) -> Result<Client> {
        let mut cached = self.client.lock().await;
        if let Some((last_used, client)) = cached
            .as_mut()
            .filter(|(last_used, _)| last_used.elapsed() < self.idle_timeout)
        {
            *last_used = Instant::now();
            return Ok(client.clone());
        }
        let mut builder = Client::builder()
            .with_endpoint(&self.endpoint)
            .with_project_id(&self.project);
        builder = match &self.auth {
            Auth::ApplicationDefault => builder,
            Auth::Anonymous => builder.with_credentials(Anonymous::new().build()),
            Auth::ServiceAccount(json) => {
                let key = serde_json::from_str(json).map_err(|_| DatabaseError::Authentication)?;
                let credentials = service_account::Builder::new(key)
                    .build()
                    .map_err(|_| DatabaseError::Authentication)?;
                builder.with_credentials(credentials)
            }
        };
        let client = tokio::time::timeout(self.connect_timeout, builder.build())
            .await
            .map_err(|_| DatabaseError::Timeout)?
            .map_err(|_| match self.auth {
                Auth::ApplicationDefault => DatabaseError::Authentication,
                _ => DatabaseError::Connection,
            })?;
        *cached = Some((Instant::now(), client.clone()));
        Ok(client)
    }

    pub(super) async fn execute(&self, query: &str, max_bytes: usize) -> Result<Vec<Value>> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| DatabaseError::Connection)?;
        let client = self.client().await?;
        let query = sql::select_body(query, sql::DialectType::BigQuery)?;
        let statement = format!(
            "SELECT TO_JSON_STRING(mcpbroker_row) AS row_json FROM (\n{query}\n) AS mcpbroker_row"
        );
        let query = client
            .query(statement)
            .set_page_size(32_u32)
            .until_done()
            .await
            .map_err(query_error)?;
        let mut stream = query.read().set_page_size(32);
        let mut rows = Rows::new(max_bytes);
        while let Some(row) = stream.next().await {
            let row = row.map_err(row_error)?;
            let encoded = row.get::<String>("row_json").map_err(row_error)?;
            if encoded.len() > max_bytes {
                anyhow::bail!("database response exceeds the configured size limit")
            }
            let row = serde_json::from_str(&encoded).map_err(|_| DatabaseError::Query)?;
            rows.push(row, encoded.len())?;
        }
        rows.finish()
    }
}

fn query_error(error: QueryError) -> DatabaseError {
    match error {
        QueryError::Rpc { source, .. } => rpc_error(
            source.http_status_code(),
            source.is_timeout(),
            source.is_authentication(),
        ),
        _ => DatabaseError::Query,
    }
}

fn row_error(error: RowError) -> DatabaseError {
    match error {
        RowError::Rpc { source, .. } => rpc_error(
            source.http_status_code(),
            source.is_timeout(),
            source.is_authentication(),
        ),
        _ => DatabaseError::Query,
    }
}

fn rpc_error(status: Option<u16>, timeout: bool, authentication: bool) -> DatabaseError {
    if authentication {
        return DatabaseError::Authentication;
    }
    match status {
        Some(401 | 403) => DatabaseError::Authentication,
        _ if timeout => DatabaseError::Timeout,
        None => DatabaseError::Connection,
        _ => DatabaseError::Query,
    }
}
