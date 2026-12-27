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
    let (id, version_key, timestamp) = match kind {
        StorageProvider::Postgres => (
            "UUID NOT NULL PRIMARY KEY DEFAULT uuidv7()
             CHECK (uuid_extract_version(id) IS NOT DISTINCT FROM 7)",
            "BYTEA GENERATED ALWAYS AS (decode(version,'escape')) STORED UNIQUE",
            "TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP",
        ),
        StorageProvider::Sqlite => (
            "BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(
                printf('%012x', CAST(unixepoch('subsec') * 1000 AS INTEGER))
                || '7' || substr(hex(randomblob(2)), 2)
                || substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(8)), 2)
             )) CHECK (
                typeof(id) = 'blob' AND length(id) = 16 AND substr(hex(id), 13, 1) = '7'
                AND substr(hex(id), 17, 1) IN ('8', '9', 'A', 'B')
             )",
            "BLOB GENERATED ALWAYS AS (CAST(version AS BLOB)) STORED UNIQUE",
            "INTEGER NOT NULL DEFAULT (unixepoch())",
        ),
    };
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS mcp_broker_migrations (
            id {id},
            version VARCHAR(20) NOT NULL CHECK (octet_length(version) = 20),
            version_key {version_key},
            checksum VARCHAR(64) NOT NULL CHECK (octet_length(checksum) = 64),
            status VARCHAR(7) NOT NULL DEFAULT 'applied' CHECK (status = 'applied'),
            tags VARCHAR(4096) NOT NULL DEFAULT '{{}}' CHECK (octet_length(tags) <= 4096),
            updated_at {timestamp},
            created_at {timestamp}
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
        sqlx::query("INSERT INTO mcp_broker_migrations (version, checksum) VALUES ($1, $2)")
            .bind(migration.version)
            .bind(checksum)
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

#[cfg(test)]
mod tests {
    use sqlx::any::AnyPoolOptions;

    use super::*;

    #[tokio::test]
    async fn sqlite_uses_binary_uuidv7_and_no_text_index_keys() -> Result<()> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        apply(&pool, StorageProvider::Sqlite).await?;
        apply(&pool, StorageProvider::Sqlite).await?;

        let invalid_primary_keys: Vec<String> = sqlx::query_scalar(
            "SELECT t.name FROM sqlite_schema t WHERE t.type='table'
             AND NOT EXISTS (
                SELECT 1 FROM pragma_table_xinfo(t.name) c
                WHERE c.name='id' AND c.type='BLOB' AND c.pk=1
             )",
        )
        .fetch_all(&pool)
        .await?;
        assert!(invalid_primary_keys.is_empty(), "{invalid_primary_keys:?}");

        let invalid_indexes: Vec<String> = sqlx::query_scalar(
            "SELECT i.name FROM sqlite_schema t
             JOIN pragma_index_list(t.name) i
             JOIN pragma_index_xinfo(i.name) k
             LEFT JOIN pragma_table_xinfo(t.name) c ON c.cid=k.cid
             WHERE t.type='table' AND k.key=1
               AND (c.type IS NULL OR c.type NOT IN ('BLOB','INTEGER','BIGINT'))",
        )
        .fetch_all(&pool)
        .await?;
        assert!(invalid_indexes.is_empty(), "{invalid_indexes:?}");

        let unbounded_columns: Vec<String> = sqlx::query_scalar(
            "SELECT t.name || '.' || c.name FROM sqlite_schema t
             JOIN pragma_table_xinfo(t.name) c
             WHERE t.type='table' AND c.type NOT IN ('BLOB','INTEGER','BIGINT')
               AND (c.type NOT LIKE 'VARCHAR(%)'
                 OR CAST(substr(c.type, 9, length(c.type)-9) AS INTEGER) <= 0)",
        )
        .fetch_all(&pool)
        .await?;
        assert!(unbounded_columns.is_empty(), "{unbounded_columns:?}");

        sqlx::query("INSERT INTO vms_servers (name) VALUES ($1)")
            .bind("x".repeat(63))
            .execute(&pool)
            .await?;
        for statement in [
            "INSERT INTO vms_servers (name) VALUES (printf('%64s','x'))",
            "INSERT INTO vms_servers (name,applied_manifest) VALUES ('over-limit',printf('%10485761s','x'))",
        ] {
            let error = sqlx::query(statement).execute(&pool).await.unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some("275")
            );
        }

        let ledger_id: Vec<u8> = sqlx::query_scalar("SELECT id FROM mcp_broker_migrations")
            .fetch_one(&pool)
            .await?;
        assert_eq!(uuid::Uuid::from_slice(&ledger_id)?.get_version_num(), 7);
        for invalid in [
            "019b0000000040008000000000000001",
            "019b0000000070000000000000000001",
        ] {
            let error =
                sqlx::query("INSERT INTO vms_servers (id,name) VALUES (unhex($1),'invalid')")
                    .bind(invalid)
                    .execute(&pool)
                    .await
                    .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some("275")
            );
        }
        Ok(())
    }
}
