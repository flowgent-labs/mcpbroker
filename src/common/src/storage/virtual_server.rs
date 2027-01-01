use anyhow::{ensure, Result};
use sqlx::{AnyPool, FromRow};

use crate::{
    config::{Secrets, StorageConfig, StorageProvider},
    model::Manifest,
};

use super::{catalog, connection};

#[derive(Clone)]
pub struct VirtualServerStore(pub(super) AnyPool, StorageProvider);

#[derive(FromRow)]
pub struct VirtualServerRecord {
    pub id: String,
    pub name: String,
    applied_manifest: String,
    pub source: String,
    pub management_owner: Option<String>,
    pub status: String,
    pub endpoint: Option<String>,
    pub tags: String,
    pub updated_at: String,
    pub created_at: String,
    pub desired_generation: Option<i64>,
    pub applied_generation: i64,
    pub attempted_generation: i64,
    pub suspended: i32,
}

impl VirtualServerRecord {
    pub fn manifest(&self) -> Result<Manifest> {
        let manifest = Manifest::from_stored(serde_json::from_str(&self.applied_manifest)?)?;
        manifest.validate()?;
        Ok(manifest)
    }
}

impl VirtualServerStore {
    pub async fn connect(config: &StorageConfig, secrets: &Secrets) -> Result<Self> {
        Ok(Self(
            connection::connect(config, secrets).await?,
            config.provider,
        ))
    }

    // Keep binary IDs in SQL joins and indexes; SQLx Any exposes UUIDs as text at the boundary.
    pub(super) fn uuid_text(&self, column: &str) -> String {
        match self.1 {
            StorageProvider::Postgres => format!("CAST({column} AS TEXT)"),
            StorageProvider::Sqlite => format!(
                "lower(substr(hex({column}),1,8)||'-'||substr(hex({column}),9,4)||'-'||
                 substr(hex({column}),13,4)||'-'||substr(hex({column}),17,4)||'-'||substr(hex({column}),21,12))",
            ),
        }
    }

    pub(super) fn uuid_parameter(&self, parameter: &str) -> String {
        match self.1 {
            StorageProvider::Postgres => format!("CAST({parameter} AS UUID)"),
            StorageProvider::Sqlite => format!("unhex(replace({parameter},'-',''))"),
        }
    }

    pub(super) fn time_key(&self, column: &str) -> String {
        match self.1 {
            StorageProvider::Postgres => column.to_owned(),
            StorageProvider::Sqlite => format!("{column}_unix"),
        }
    }

    pub async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.0).await?;
        Ok(())
    }

    pub async fn import(&self, manifests: &[Manifest]) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        for manifest in manifests {
            manifest.validate()?;
            let changed = sqlx::query(
                "INSERT INTO vms_servers (name, applied_manifest, source, status, tags, updated_at, created_at)
                 VALUES ($1, $2, 'local', 'imported', $3, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
                 ON CONFLICT (name_key) DO UPDATE SET applied_manifest = excluded.applied_manifest,
                     source = 'local', status = 'imported', tags = excluded.tags, updated_at = excluded.updated_at
                 WHERE vms_servers.desired_manifest IS NULL
                   AND (vms_servers.source = 'local' OR vms_servers.applied_manifest IS NULL)",
            )
            .bind(&manifest.metadata.name)
            .bind(serde_json::to_string(manifest)?)
            .bind(serde_json::to_string(&manifest.metadata.labels)?)
            .execute(&mut *transaction)
            .await?;
            ensure!(
                changed.rows_affected() == 1,
                "local manifest {} conflicts with a server managed by another source",
                manifest.metadata.name
            );
            catalog::sync(&mut transaction, &manifest.metadata.name, Some(manifest)).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn reserve(&self, manifest: &Manifest, desired: Option<(&str, i64)>) -> Result<bool> {
        manifest.validate()?;
        let document = serde_json::to_string(manifest)?;
        let tags = serde_json::to_string(&manifest.metadata.labels)?;
        let mut transaction = self.0.begin().await?;
        let result = if let Some((owner, generation)) = desired {
            sqlx::query(
                "UPDATE vms_servers
                 SET applied_manifest = $2, source = 'online', management_owner = $3,
                     status = 'provisioning', tags = $4, updated_at = CURRENT_TIMESTAMP
                 WHERE name_key = $1 AND applied_manifest IS NULL AND desired_owner = $3
                   AND desired_manifest IS NOT NULL AND desired_generation = $5",
            )
            .bind(manifest.metadata.name.as_bytes())
            .bind(document)
            .bind(owner)
            .bind(tags)
            .bind(generation)
            .execute(&mut *transaction)
            .await?
        } else {
            sqlx::query(
                "INSERT INTO vms_servers (name, applied_manifest, source, status, tags, updated_at, created_at)
                 VALUES ($1, $2, 'online', 'provisioning', $3, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
                 ON CONFLICT (name_key) DO UPDATE SET applied_manifest = excluded.applied_manifest,
                     source = 'online', status = 'provisioning', tags = excluded.tags, updated_at = excluded.updated_at,
                     applied_generation = 0, attempted_generation = 0, suspended = 0
                 WHERE vms_servers.applied_manifest IS NULL
                   AND vms_servers.desired_manifest IS NULL",
            )
            .bind(&manifest.metadata.name)
            .bind(document)
            .bind(tags)
            .execute(&mut *transaction)
            .await?
        };
        let changed = result.rows_affected() == 1;
        if changed {
            catalog::sync(&mut transaction, &manifest.metadata.name, Some(manifest)).await?;
        }
        transaction.commit().await?;
        Ok(changed)
    }

    pub async fn get(&self, name: &str) -> Result<Option<VirtualServerRecord>> {
        let id = self.uuid_text("id");
        Ok(sqlx::query_as(&format!(
            "SELECT {id} AS id,name,applied_manifest,source,management_owner,status,endpoint,tags,
             CAST(updated_at AS TEXT) AS updated_at,CAST(created_at AS TEXT) AS created_at,
             desired_generation,applied_generation,attempted_generation,suspended FROM vms_servers WHERE name_key = $1 AND applied_manifest IS NOT NULL",
        ))
        .bind(name.as_bytes())
        .fetch_optional(&self.0)
        .await?)
    }

    pub async fn list(&self) -> Result<Vec<VirtualServerRecord>> {
        let id = self.uuid_text("id");
        Ok(sqlx::query_as(&format!(
            "SELECT {id} AS id,name,applied_manifest,source,management_owner,status,endpoint,tags,
             CAST(updated_at AS TEXT) AS updated_at,CAST(created_at AS TEXT) AS created_at,
             desired_generation,applied_generation,attempted_generation,suspended FROM vms_servers WHERE applied_manifest IS NOT NULL ORDER BY name",
        ))
        .fetch_all(&self.0)
        .await?)
    }

    pub async fn transition(
        &self,
        name: &str,
        from: &str,
        to: &str,
        endpoint: Option<&str>,
    ) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE vms_servers SET status = $1, endpoint = $2, updated_at = CURRENT_TIMESTAMP,
             applied_generation = CASE WHEN $1 = 'ready' THEN COALESCE(desired_generation,applied_generation) ELSE applied_generation END
             WHERE name_key = $3 AND status = $4 AND source = 'online' AND applied_manifest IS NOT NULL",
        )
        .bind(to).bind(endpoint).bind(name.as_bytes()).bind(from)
        .execute(&self.0).await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn finish_provision(&self, manifest: &Manifest, endpoint: &str) -> Result<bool> {
        manifest.validate()?;
        let name = &manifest.metadata.name;
        let mut transaction = self.0.begin().await?;
        let result = sqlx::query(
            "UPDATE vms_servers SET status='ready', endpoint=$2, applied_manifest=$3,
             applied_generation=COALESCE(desired_generation,applied_generation), updated_at=CURRENT_TIMESTAMP
             WHERE name_key=$1 AND status='provisioning' AND source='online' AND applied_manifest IS NOT NULL",
        )
        .bind(name.as_bytes()).bind(endpoint).bind(serde_json::to_string(manifest)?)
        .execute(&mut *transaction).await?;
        if result.rows_affected() == 0 {
            return Ok(false);
        }
        catalog::sync(&mut transaction, name, Some(manifest)).await?;
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn remove(&self, name: &str) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        catalog::sync(&mut transaction, name, None).await?;
        sqlx::query(
            "DELETE FROM vms_servers
             WHERE name_key = $1 AND status = 'deleting' AND source = 'online' AND desired_owner IS NULL
               AND NOT EXISTS (SELECT 1 FROM dep_instances WHERE server_id = vms_servers.id)
               AND NOT EXISTS (SELECT 1 FROM vms_backends WHERE server_id = vms_servers.id)
               AND NOT EXISTS (SELECT 1 FROM vms_native_tools WHERE server_id = vms_servers.id)
               AND NOT EXISTS (SELECT 1 FROM vms_virtual_tools WHERE server_id = vms_servers.id)",
        )
        .bind(name.as_bytes())
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE vms_servers
             SET applied_manifest = NULL, management_owner = NULL, endpoint = NULL, updated_at = CURRENT_TIMESTAMP, suspended = 0,
                 desired_manifest = CASE WHEN desired_owner = 'console' THEN NULL ELSE desired_manifest END,
                 desired_generation = CASE WHEN desired_owner = 'console' THEN NULL ELSE desired_generation END,
                 desired_owner = CASE WHEN desired_owner = 'console' THEN NULL ELSE desired_owner END,
                 status = CASE WHEN desired_manifest IS NULL OR desired_owner = 'console' THEN 'deleted' ELSE 'pending' END
             WHERE name_key = $1 AND status = 'deleting' AND source = 'online'",
        )
        .bind(name.as_bytes())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}
