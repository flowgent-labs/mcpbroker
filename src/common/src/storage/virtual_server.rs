use anyhow::{ensure, Result};
use chrono::Utc;
use sqlx::{AnyPool, FromRow};
use uuid::Uuid;

use crate::{
    config::{Secrets, StorageConfig},
    model::Manifest,
};

use super::connection;

#[derive(Clone)]
pub struct VirtualServerStore(pub(super) AnyPool);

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
}

impl VirtualServerRecord {
    pub fn manifest(&self) -> Result<Manifest> {
        let manifest = Manifest::from_stored(serde_json::from_str(&self.applied_manifest)?)?;
        manifest.validate_resolved()?;
        Ok(manifest)
    }
}

impl VirtualServerStore {
    pub async fn connect(config: &StorageConfig, secrets: &Secrets) -> Result<Self> {
        Ok(Self(connection::connect(config, secrets).await?))
    }

    pub async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.0).await?;
        Ok(())
    }

    pub async fn import(&self, manifests: &[Manifest]) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        for manifest in manifests {
            manifest.validate_resolved()?;
            let changed = sqlx::query(
                "INSERT INTO virtual_mcp_servers (id, name, applied_manifest, source, status, tags, updated_at, created_at)
                 VALUES ($1, $2, $3, 'local', 'imported', $4, $5, $5)
                 ON CONFLICT (name) DO UPDATE SET applied_manifest = excluded.applied_manifest,
                     source = 'local', status = 'imported', tags = excluded.tags, updated_at = excluded.updated_at
                 WHERE virtual_mcp_servers.desired_manifest IS NULL
                   AND (virtual_mcp_servers.source = 'local' OR virtual_mcp_servers.applied_manifest IS NULL)",
            )
            .bind(Uuid::now_v7().to_string())
            .bind(&manifest.metadata.name)
            .bind(serde_json::to_string(manifest)?)
            .bind(serde_json::to_string(&manifest.metadata.labels)?)
            .bind(Utc::now().to_rfc3339())
            .execute(&mut *transaction)
            .await?;
            ensure!(
                changed.rows_affected() == 1,
                "local manifest {} conflicts with a server managed by another source",
                manifest.metadata.name
            );
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn reserve(&self, manifest: &Manifest, desired: Option<(&str, i64)>) -> Result<bool> {
        manifest.validate_resolved()?;
        let document = serde_json::to_string(manifest)?;
        let tags = serde_json::to_string(&manifest.metadata.labels)?;
        let now = Utc::now().to_rfc3339();
        let result = if let Some((owner, generation)) = desired {
            sqlx::query(
                "UPDATE virtual_mcp_servers
                 SET applied_manifest = $2, source = 'online', management_owner = $3,
                     status = 'provisioning', tags = $4, updated_at = $5
                 WHERE name = $1 AND applied_manifest IS NULL AND desired_owner = $3
                   AND desired_manifest IS NOT NULL AND desired_generation = $6",
            )
            .bind(&manifest.metadata.name)
            .bind(document)
            .bind(owner)
            .bind(tags)
            .bind(now)
            .bind(generation)
            .execute(&self.0)
            .await?
        } else {
            sqlx::query(
                "INSERT INTO virtual_mcp_servers (id, name, applied_manifest, source, status, tags, updated_at, created_at)
                 VALUES ($1, $2, $3, 'online', 'provisioning', $4, $5, $5)
                 ON CONFLICT (name) DO UPDATE SET applied_manifest = excluded.applied_manifest,
                     source = 'online', status = 'provisioning', tags = excluded.tags, updated_at = excluded.updated_at
                 WHERE virtual_mcp_servers.applied_manifest IS NULL
                   AND virtual_mcp_servers.desired_manifest IS NULL",
            )
            .bind(Uuid::now_v7().to_string())
            .bind(&manifest.metadata.name)
            .bind(document)
            .bind(tags)
            .bind(now)
            .execute(&self.0)
            .await?
        };
        Ok(result.rows_affected() == 1)
    }

    pub async fn get(&self, name: &str) -> Result<Option<VirtualServerRecord>> {
        Ok(sqlx::query_as(
            "SELECT * FROM virtual_mcp_servers WHERE name = $1 AND applied_manifest IS NOT NULL",
        )
        .bind(name)
        .fetch_optional(&self.0)
        .await?)
    }

    pub async fn list(&self) -> Result<Vec<VirtualServerRecord>> {
        Ok(sqlx::query_as(
            "SELECT * FROM virtual_mcp_servers WHERE applied_manifest IS NOT NULL ORDER BY name",
        )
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
            "UPDATE virtual_mcp_servers SET status = $1, endpoint = $2, updated_at = $3
             WHERE name = $4 AND status = $5 AND source = 'online' AND applied_manifest IS NOT NULL",
        )
        .bind(to).bind(endpoint).bind(Utc::now().to_rfc3339()).bind(name).bind(from)
        .execute(&self.0).await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn remove(&self, name: &str) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        sqlx::query(
            "DELETE FROM virtual_mcp_servers
             WHERE name = $1 AND status = 'deleting' AND source = 'online' AND desired_owner IS NULL",
        )
        .bind(name)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE virtual_mcp_servers
             SET applied_manifest = NULL, management_owner = NULL, endpoint = NULL, updated_at = $2,
                 status = CASE WHEN desired_manifest IS NULL THEN 'deleted' ELSE 'pending' END
             WHERE name = $1 AND status = 'deleting' AND source = 'online'",
        )
        .bind(name)
        .bind(Utc::now().to_rfc3339())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}
