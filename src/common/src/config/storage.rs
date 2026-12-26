use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    pub provider: StorageProvider,
    pub sqlite: SqliteConfig,
    pub postgres: PostgresConfig,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub enum StorageProvider {
    #[default]
    #[serde(rename = "SQLite", alias = "sqlite")]
    Sqlite,
    #[serde(rename = "Postgres", alias = "postgres", alias = "PostgreSQL")]
    Postgres,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SqliteConfig {
    pub url: String,
    pub max_connections: u32,
    #[serde(with = "humantime_serde")]
    pub connect_timeout: Duration,
}

impl Default for SqliteConfig {
    fn default() -> Self {
        Self {
            url: "sqlite:///opt/mcpbroker/.sqlite/mcpbroker.db".into(),
            max_connections: 5,
            connect_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PostgresConfig {
    pub url: String,
    pub username: String,
    pub secret_ref: String,
    pub max_connections: u32,
    pub min_connections: u32,
    #[serde(with = "humantime_serde")]
    pub connect_timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub idle_timeout: Duration,
    pub validate_on_acquire: bool,
}

impl Default for PostgresConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            username: String::new(),
            secret_ref: String::new(),
            max_connections: 20,
            min_connections: 0,
            connect_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(600),
            validate_on_acquire: true,
        }
    }
}
