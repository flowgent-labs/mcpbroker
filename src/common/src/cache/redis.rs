use std::time::Duration;

use anyhow::{ensure, Result};
use redis::{cluster::ClusterClientBuilder, cluster_async::ClusterConnection, AsyncCommands as _};

use crate::config::{RedisConfig, Secrets};

pub(super) struct RedisCache {
    connection: ClusterConnection,
    key_prefix: String,
}

impl RedisCache {
    pub(super) async fn connect(config: &RedisConfig, secrets: &Secrets) -> Result<Self> {
        ensure!(
            !config.nodes.is_empty(),
            "Redis cache requires at least one cluster node"
        );
        ensure!(
            !config.key_prefix.is_empty(),
            "Redis cache key_prefix is empty"
        );
        ensure!(
            config.min_retry_wait <= config.max_retry_wait,
            "invalid Redis retry waits"
        );
        let password = secrets.resolve_optional(&config.secret_ref)?;
        let mut builder = ClusterClientBuilder::new(config.nodes.clone())
            .connection_timeout(config.connection_timeout)
            .response_timeout(config.response_timeout)
            .retries(config.retries)
            .min_retry_wait(millis(config.min_retry_wait))
            .max_retry_wait(millis(config.max_retry_wait));
        if !config.username.is_empty() {
            builder = builder.username(&config.username);
        }
        if let Some(password) = password.filter(|value| !value.is_empty()) {
            builder = builder.password(&password);
        }
        if config.read_from_replica {
            builder = builder.read_from_replicas();
        }
        let client = builder.build()?;
        for attempt in 0..=config.retries {
            let result = async {
                let mut connection = client.get_async_connection().await?;
                redis::cmd("PING")
                    .query_async::<String>(&mut connection)
                    .await?;
                Ok::<_, redis::RedisError>(connection)
            }
            .await;
            match result {
                Ok(connection) => {
                    return Ok(Self {
                        connection,
                        key_prefix: config.key_prefix.trim_end_matches(':').into(),
                    })
                }
                Err(error) if attempt == config.retries => return Err(error.into()),
                Err(error) => {
                    tracing::warn!(%error, attempt = attempt + 1, "Redis cache unavailable during startup");
                    let backoff = config
                        .min_retry_wait
                        .saturating_mul(1_u32 << attempt.min(31));
                    tokio::time::sleep(backoff.min(config.max_retry_wait)).await;
                }
            }
        }
        unreachable!("Redis connection attempts always return a result")
    }

    pub(super) async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let mut connection = self.connection.clone();
        Ok(connection.get(format!("{}:{key}", self.key_prefix)).await?)
    }

    pub(super) async fn put(&self, key: &str, value: Vec<u8>, ttl: Duration) -> Result<()> {
        let mut connection = self.connection.clone();
        Ok(connection
            .set_ex(
                format!("{}:{key}", self.key_prefix),
                value,
                ttl.as_secs().max(1),
            )
            .await?)
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
