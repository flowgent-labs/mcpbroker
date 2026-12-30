use std::{io::Write, net::SocketAddr, time::Duration};

use anyhow::{Context, Result};
use bson::{doc, Bson, Document};
use futures::TryStreamExt;
use mcpbroker_common::{
    config::Secrets,
    model::{
        mongo::{
            collection_allowed, comparison_operator, MongoFind, MongoList, MongoQuery,
            SortDirection,
        },
        DatabaseAuthMode,
    },
};
use mongodb::{
    options::{AuthMechanism, ClientOptions, Credential, ServerAddress, Tls, TlsOptions},
    Client,
};
use tempfile::NamedTempFile;

use super::{credential, driver_address, Database, DatabaseError, Rows};

pub(super) struct Mongo {
    database: mongodb::Database,
    _tls_files: Vec<NamedTempFile>,
}

impl Mongo {
    pub(super) fn new(
        database: &Database,
        secrets: &Secrets,
        local: Option<SocketAddr>,
    ) -> Result<Self> {
        let backend = &database.backend;
        let settings = &database.settings;
        let endpoint = &settings.endpoint;
        let (host, port) = driver_address(endpoint, 27017, local)?;
        let mut options = ClientOptions::builder()
            .hosts(vec![ServerAddress::Tcp {
                host,
                port: Some(port),
            }])
            .direct_connection(true)
            .connect_timeout(settings.connect_timeout)
            .server_selection_timeout(settings.connect_timeout)
            .max_pool_size(settings.max_connections)
            .max_idle_time(settings.idle_timeout)
            .build();
        if let Some(auth) = backend.database_auth() {
            let mtls = auth.mode == DatabaseAuthMode::Mtls;
            let mut login = Credential::default();
            login.source = Some(if mtls { "$external" } else { database.name() }.into());
            login.username = auth.username.clone();
            login.password = credential(backend, secrets)?;
            login.mechanism = match auth.mode {
                DatabaseAuthMode::Mtls => Some(AuthMechanism::MongoDbX509),
                DatabaseAuthMode::Scram => Some(AuthMechanism::ScramSha256),
                _ => None,
            };
            options.credential = Some(login);
        }
        let mut tls_files = Vec::new();
        if local.is_none() && database.dialect.tls_enabled(endpoint, backend.tls.as_ref()) {
            let mut tls = TlsOptions::default();
            if let Some(config) = &backend.tls {
                if !config.ca_cert.is_empty() {
                    let file = pem_file(&config.ca_cert)?;
                    tls.ca_file_path = Some(file.path().to_owned());
                    tls_files.push(file);
                }
                if !config.client_cert.is_empty() {
                    let file = pem_file(&format!(
                        "{}\n{}",
                        config.client_cert,
                        config
                            .client_key_pem(secrets)
                            .map_err(|_| DatabaseError::Authentication)?
                    ))?;
                    tls.cert_key_file_path = Some(file.path().to_owned());
                    tls_files.push(file);
                }
            }
            options.tls = Some(Tls::Enabled(tls));
        }
        Ok(Self {
            database: Client::with_options(options)
                .map_err(mongo_error)?
                .database(database.name()),
            _tls_files: tls_files,
        })
    }

    pub(super) async fn execute(
        &self,
        query: MongoQuery,
        allowed: &[String],
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Vec<serde_json::Value>> {
        match query {
            MongoQuery::List(query) => self.list_collections(query, allowed, max_bytes).await,
            MongoQuery::Find(query) => self.find(query, timeout, max_bytes).await,
        }
    }

    async fn list_collections(
        &self,
        query: MongoList,
        allowed: &[String],
        max_bytes: usize,
    ) -> Result<Vec<serde_json::Value>> {
        let mut command = doc! {
            "listCollections": 1, "nameOnly": true, "authorizedCollections": true,
            "cursor": {"batchSize": query.limit.min(16) as i32}
        };
        if !allowed.iter().any(|name| name == "*") {
            command.insert("filter", doc! {"name": {"$in": allowed.to_vec()}});
        }
        let mut cursor = self
            .database
            .run_cursor_command(command)
            .await
            .map_err(mongo_error)?;
        let mut output = Rows::new(max_bytes);
        while let Some(entry) = cursor.try_next().await.map_err(mongo_error)? {
            let name = entry
                .get_str("name")
                .context("MongoDB collection name is missing")?;
            if collection_allowed(name, allowed) {
                let row = serde_json::json!({"name": name});
                output.push(row, name.len() + b"{\"name\":\"\"}".len())?;
                if output.values.len() == query.limit as usize {
                    break;
                }
            }
        }
        output.finish()
    }

    async fn find(
        &self,
        query: MongoFind,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Vec<serde_json::Value>> {
        let mut filter = Document::new();
        for (field, value) in query.filter {
            let value = match value {
                serde_json::Value::Object(comparisons) => {
                    let mut conditions = Document::new();
                    for (operator, value) in comparisons {
                        let operator = comparison_operator(&operator)
                            .context("unsupported MongoDB comparison")?;
                        conditions.insert(operator, scalar(value)?);
                    }
                    Bson::Document(conditions)
                }
                value => scalar(value)?,
            };
            filter.insert(field, value);
        }
        let collection = self.database.collection::<Document>(&query.collection);
        let mut find = collection
            .find(filter)
            .limit(i64::from(query.limit))
            .skip(u64::from(query.offset))
            .batch_size(query.limit.min(16))
            .max_time(timeout.max(Duration::from_millis(1)));
        if !query.projection.is_empty() {
            let mut projection: Document = query
                .projection
                .into_iter()
                .map(|field| (field, Bson::Int32(1)))
                .collect();
            if !projection.contains_key("_id") {
                projection.insert("_id", 0);
            }
            find = find.projection(projection);
        }
        if let Some(sort) = query.sort {
            let direction = match sort.direction {
                SortDirection::Asc => 1,
                SortDirection::Desc => -1,
            };
            let order: Document = sort
                .fields()
                .iter()
                .map(|field| (field.clone(), Bson::Int32(direction)))
                .collect();
            find = find.sort(order);
        }
        let mut cursor = find.await.map_err(mongo_error)?;
        let mut output = Rows::new(max_bytes);
        while let Some(document) = cursor.try_next().await.map_err(mongo_error)? {
            let row = Bson::Document(document).into_relaxed_extjson();
            let bytes = serde_json::to_vec(&row)?.len();
            output.push(row, bytes)?;
        }
        output.finish()
    }
}

fn scalar(value: serde_json::Value) -> Result<Bson> {
    Ok(match value {
        serde_json::Value::Null => Bson::Null,
        serde_json::Value::Bool(value) => Bson::Boolean(value),
        serde_json::Value::String(value) => Bson::String(value),
        serde_json::Value::Number(value) => match value.as_i64() {
            Some(value) => Bson::Int64(value),
            None if !value.is_u64() => {
                Bson::Double(value.as_f64().context("invalid MongoDB numeric filter")?)
            }
            None => anyhow::bail!("MongoDB integer filter exceeds the signed 64-bit range"),
        },
        _ => anyhow::bail!("MongoDB equality filters require scalar values"),
    })
}

fn pem_file(pem: &str) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new()?;
    file.write_all(pem.as_bytes())?;
    Ok(file)
}

fn mongo_error(error: mongodb::error::Error) -> DatabaseError {
    use mongodb::error::ErrorKind;
    match error.kind.as_ref() {
        ErrorKind::Authentication { .. } => DatabaseError::Authentication,
        ErrorKind::ServerSelection { .. } | ErrorKind::Io(_) => DatabaseError::Connection,
        ErrorKind::Command(error) if matches!(error.code, 13 | 18) => DatabaseError::Authentication,
        ErrorKind::Command(error) if error.code == 50 => DatabaseError::Timeout,
        _ => DatabaseError::Query,
    }
}
