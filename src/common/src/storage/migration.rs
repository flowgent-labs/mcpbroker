use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use sqlx::AnyPool;

use crate::config::StorageProvider;

struct Migration {
    version: &'static str,
    ddl: &'static str,
    dml: &'static str,
}

impl Migration {
    fn checksum(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(self.ddl.as_bytes());
        digest.update([0]);
        digest.update(self.dml.as_bytes());
        format!("{:x}", digest.finalize())
    }
}

include!(concat!(env!("OUT_DIR"), "/broker_migrations.rs"));

pub(super) async fn apply(pool: &AnyPool, kind: StorageProvider) -> Result<()> {
    let (mut transaction, migrations) = match kind {
        StorageProvider::Sqlite => (pool.begin_with("BEGIN IMMEDIATE").await?, SQLITE),
        StorageProvider::Postgres => {
            let mut transaction = pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(5567386564428145281)::text")
                .execute(&mut *transaction)
                .await?;
            (transaction, POSTGRES)
        }
    };
    let uuid_check = match kind {
        StorageProvider::Postgres => {
            "id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'"
        }
        StorageProvider::Sqlite => {
            "length(id) = 36 AND length(replace(id, '-', '')) = 32
            AND substr(id, 9, 1) = '-' AND substr(id, 14, 1) = '-'
            AND substr(id, 19, 1) = '-' AND substr(id, 24, 1) = '-'
            AND substr(id, 15, 1) = '7' AND substr(id, 20, 1) IN ('8', '9', 'a', 'b')
            AND id NOT GLOB '*[^0-9a-f-]*'"
        }
    };
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS mcp_broker_migrations (
            id TEXT NOT NULL PRIMARY KEY CHECK ({uuid_check}),
            version TEXT NOT NULL UNIQUE,
            checksum TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'applied' CHECK (status = 'applied'),
            tags TEXT NOT NULL DEFAULT '{{}}',
            updated_at TEXT NOT NULL,
            created_at TEXT NOT NULL
        )",
    ))
    .execute(&mut *transaction)
    .await?;
    let mut applied: std::collections::BTreeMap<String, String> =
        sqlx::query_as::<_, (String, String)>(
            "SELECT version, checksum FROM mcp_broker_migrations",
        )
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .collect();
    let mut pending = false;
    for migration in migrations {
        let checksum = migration.checksum();
        if let Some(previous) = applied.remove(migration.version) {
            ensure!(
                !pending,
                "migration {} precedes a version already applied",
                migration.version
            );
            ensure!(
                previous == checksum,
                "applied migration {} has changed",
                migration.version
            );
            continue;
        }
        pending = true;
        sqlx::raw_sql(migration.ddl)
            .execute(&mut *transaction)
            .await
            .with_context(|| format!("apply DDL migration {}", migration.version))?;
        if migration
            .dml
            .lines()
            .map(str::trim)
            .any(|line| !line.is_empty() && !line.starts_with("--"))
        {
            sqlx::raw_sql(migration.dml)
                .execute(&mut *transaction)
                .await
                .with_context(|| format!("apply DML migration {}", migration.version))?;
        }
        sqlx::query(
            "INSERT INTO mcp_broker_migrations (id, version, checksum, updated_at, created_at)
             VALUES ($1, $2, $3, $4, $4)",
        )
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(migration.version)
        .bind(checksum)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(&mut *transaction)
        .await?;
    }
    ensure!(
        applied.is_empty(),
        "database contains migrations unknown to this binary"
    );
    transaction.commit().await?;
    Ok(())
}
