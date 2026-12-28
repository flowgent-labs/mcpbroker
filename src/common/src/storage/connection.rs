use std::path::Path;

use anyhow::{ensure, Context, Result};
use sqlx::{any::AnyPoolOptions, AnyPool};

use crate::config::{Secrets, SqliteConfig, StorageConfig, StorageProvider};

use super::migration;

pub(super) async fn connect(config: &StorageConfig, secrets: &Secrets) -> Result<AnyPool> {
    sqlx::any::install_default_drivers();
    let options = AnyPoolOptions::new();
    let pool = match config.provider {
        StorageProvider::Sqlite => connect_sqlite(&config.sqlite, options).await?,
        StorageProvider::Postgres => {
            ensure!(
                cfg!(feature = "db-postgres"),
                "PostgreSQL storage requires Cargo feature db-postgres"
            );
            let postgres = &config.postgres;
            let mut url = reqwest::Url::parse(&postgres.url).context("invalid PostgreSQL URL")?;
            ensure!(
                matches!(url.scheme(), "postgres" | "postgresql"),
                "expected a PostgreSQL URL"
            );
            ensure!(
                url.username().is_empty() && url.password().is_none(),
                "set PostgreSQL credentials in storage.postgres.username and secret_ref"
            );
            if !postgres.username.is_empty() {
                url.set_username(&postgres.username)
                    .map_err(|_| anyhow::anyhow!("invalid PostgreSQL username"))?;
            }
            let password = secrets.resolve_optional(&postgres.secret_ref)?;
            if let Some(password) = password.filter(|value| !value.is_empty()) {
                url.set_password(Some(&password))
                    .map_err(|_| anyhow::anyhow!("invalid PostgreSQL password"))?;
            }
            ensure!(
                postgres.max_connections > 0
                    && postgres.min_connections <= postgres.max_connections,
                "invalid PostgreSQL pool sizes"
            );
            options
                .max_connections(postgres.max_connections)
                .min_connections(postgres.min_connections)
                .acquire_timeout(postgres.connect_timeout)
                .idle_timeout((!postgres.idle_timeout.is_zero()).then_some(postgres.idle_timeout))
                .test_before_acquire(postgres.validate_on_acquire)
                .connect(url.as_str())
                .await?
        }
    };
    migration::apply(&pool, config.provider).await?;
    Ok(pool)
}

async fn connect_sqlite(config: &SqliteConfig, options: AnyPoolOptions) -> Result<AnyPool> {
    ensure!(
        config.max_connections > 0,
        "SQLite max_connections must be positive"
    );
    let dsn = &config.url;
    let options = options.acquire_timeout(config.connect_timeout);
    if matches!(
        dsn.as_str(),
        ":memory:" | "sqlite::memory:" | "file::memory:"
    ) {
        return Ok(options
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?);
    }
    let path = dsn
        .strip_prefix("sqlite://")
        .or_else(|| dsn.strip_prefix("file:"))
        .unwrap_or(dsn);
    let (file, query) = path.split_once('?').unwrap_or((path, ""));
    ensure!(!file.is_empty(), "SQLite path is empty");
    if let Some(parent) = Path::new(file)
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut params: Vec<_> = query.split('&').filter(|part| !part.is_empty()).collect();
    if !params.iter().any(|option| option.starts_with("mode=")) {
        params.push("mode=rwc");
    }
    let dsn = format!("sqlite://{file}?{}", params.join("&"));
    Ok(options
        .max_connections(config.max_connections)
        .connect(&dsn)
        .await?)
}
