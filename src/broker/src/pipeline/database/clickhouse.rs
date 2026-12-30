use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use clickhouse::{
    errors::{DriverError, Error},
    types::Value as NativeValue,
    Options, Pool,
};
use futures::TryStreamExt;
use mcpbroker_common::config::Secrets;
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;

use super::{credential, Database, DatabaseError, Rows};

pub(super) struct ClickHouse {
    options: Options,
    pool: Arc<Mutex<Option<IdlePool>>>,
    permits: Semaphore,
    connect_timeout: Duration,
}

struct IdlePool {
    pool: Arc<Pool>,
    last_available: Instant,
}

struct PoolLease<'a> {
    owner: &'a Mutex<Option<IdlePool>>,
    pool: Arc<Pool>,
}

impl Drop for PoolLease<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.owner.lock() {
            if let Some(state) = state.as_mut() {
                state.last_available = Instant::now();
            }
        }
    }
}

impl ClickHouse {
    pub(super) fn new(
        database: &Database,
        secrets: &Secrets,
        local: Option<SocketAddr>,
    ) -> Result<Self> {
        let backend = &database.backend;
        let settings = &database.settings;
        let mut endpoint = settings.endpoint.clone();
        let secure = database
            .dialect
            .tls_enabled(&endpoint, backend.tls.as_ref());
        if endpoint.port().is_none() {
            endpoint
                .set_port(Some(if secure { 9440 } else { 9000 }))
                .map_err(|_| DatabaseError::Connection)?;
        }
        if let Some(local) = local {
            endpoint = reqwest::Url::parse(&format!("tcp://{local}"))?;
        }
        let username = backend
            .database_auth()
            .and_then(|auth| auth.username.as_deref())
            .unwrap_or("default");
        let password = credential(backend, secrets)?.unwrap_or_default();
        let options = Options::new(endpoint)
            .database(database.name())
            .username(username)
            .password(&password)
            .secure(secure && local.is_none())
            .pool_min(settings.max_connections as usize)
            .pool_max(settings.max_connections as usize)
            .send_retries(0)
            .connection_timeout(settings.connect_timeout)
            .with_setting("readonly", 1u64, true);
        let options = if local.is_some() {
            // A ping crosses both FILE queues and can exceed the driver's 500 ms default.
            options.ping_timeout(settings.connect_timeout)
        } else {
            options
        };
        let pool = Arc::new(Mutex::new(None::<IdlePool>));
        let weak_pool = Arc::downgrade(&pool);
        let idle_timeout = settings.idle_timeout;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(idle_timeout).await;
                let Some(pool) = weak_pool.upgrade() else {
                    break;
                };
                let Ok(mut state) = pool.lock() else { break };
                if state.as_ref().is_some_and(|state| {
                    Arc::strong_count(&state.pool) == 1
                        && state.last_available.elapsed() >= idle_timeout
                }) {
                    state.take();
                }
            }
        });
        Ok(Self {
            options,
            pool,
            permits: Semaphore::new(settings.max_connections as usize),
            connect_timeout: settings.connect_timeout,
        })
    }

    fn pool(&self) -> Result<PoolLease<'_>> {
        let mut guard = self.pool.lock().map_err(|_| DatabaseError::Connection)?;
        let state = guard.get_or_insert_with(|| IdlePool {
            pool: Arc::new(Pool::new(self.options.clone())),
            last_available: Instant::now(),
        });
        Ok(PoolLease {
            owner: &self.pool,
            pool: state.pool.clone(),
        })
    }

    pub(super) async fn execute(&self, query: &str, max_bytes: usize) -> Result<Vec<Value>> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| DatabaseError::Connection)?;
        let pool = self.pool()?;
        let mut connection = tokio::time::timeout(self.connect_timeout, pool.pool.get_handle())
            .await
            .map_err(|_| DatabaseError::Timeout)?
            .map_err(|error| classify(error, DatabaseError::Connection))?;
        let mut rows = Rows::new(max_bytes);
        {
            let mut blocks = connection.query(query).stream_blocks();
            while let Some(block) = blocks
                .try_next()
                .await
                .map_err(|error| classify(error, DatabaseError::Query))?
            {
                for index in 0..block.row_count() {
                    let mut row = Map::new();
                    for (column_index, column) in block.columns().iter().enumerate() {
                        let value: NativeValue = block
                            .get(index, column_index)
                            .map_err(|_| DatabaseError::Query)?;
                        row.insert(column.name().to_owned(), to_json(value));
                    }
                    let row = Value::Object(row);
                    let bytes = serde_json::to_vec(&row)
                        .map_err(|_| DatabaseError::Query)?
                        .len();
                    rows.push(row, bytes)?;
                }
            }
        }
        rows.finish()
    }
}

fn classify(error: Error, fallback: DatabaseError) -> DatabaseError {
    match error {
        Error::Server(error) if matches!(error.code, 192 | 497 | 516) => {
            DatabaseError::Authentication
        }
        Error::Server(error) if error.code == 159 => DatabaseError::Timeout,
        Error::Driver(DriverError::Timeout) => DatabaseError::Timeout,
        Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => DatabaseError::Timeout,
        Error::Connection(_) | Error::Io(_) => DatabaseError::Connection,
        _ => fallback,
    }
}

fn to_json(value: NativeValue) -> Value {
    match value {
        NativeValue::Bool(value) => json!(value),
        NativeValue::Int8(value) => json!(value),
        NativeValue::Int16(value) => json!(value),
        NativeValue::Int32(value) => json!(value),
        NativeValue::Int64(value) => json!(value),
        NativeValue::UInt8(value) => json!(value),
        NativeValue::UInt16(value) => json!(value),
        NativeValue::UInt32(value) => json!(value),
        NativeValue::UInt64(value) => json!(value),
        NativeValue::Float32(value) => json!(value),
        NativeValue::Float64(value) => json!(value),
        NativeValue::String(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) => json!(text),
            Err(_) => json!(bytes.as_slice()),
        },
        NativeValue::Nullable(value) => value.right().map_or(Value::Null, |inner| to_json(*inner)),
        NativeValue::Array(_, values) | NativeValue::Tuple(values) => {
            Value::Array(values.iter().cloned().map(to_json).collect())
        }
        NativeValue::Map(_, _, values) => Value::Object(
            values
                .iter()
                .map(|(key, value)| (key.to_string(), to_json(value.clone())))
                .collect(),
        ),
        NativeValue::Json(values) => Value::Object(
            values
                .iter()
                .map(|(path, value)| (path.clone(), to_json(value.clone())))
                .collect(),
        ),
        other => Value::String(other.to_string()),
    }
}
