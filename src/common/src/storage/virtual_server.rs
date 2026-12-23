use anyhow::{ensure, Result};
use chrono::Utc;
use sqlx::{AnyPool, FromRow};

use crate::{
    config::{SecretConfig, StorageConfig},
    model::Manifest,
};

use super::connection;

#[derive(Clone)]
pub struct VirtualServerStore(pub(super) AnyPool);

#[derive(FromRow)]
pub struct VirtualServerRecord {
    pub name: String,
    manifest: String,
    pub source: String,
    pub management_owner: Option<String>,
    pub status: String,
    pub endpoint: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl VirtualServerRecord {
    pub fn manifest(&self) -> Result<Manifest> {
        Manifest::from_resource(serde_json::from_str(&self.manifest)?)
    }
}

impl VirtualServerStore {
    pub async fn connect(config: &StorageConfig, secrets: &SecretConfig) -> Result<Self> {
        Ok(Self(connection::connect(config, secrets).await?))
    }

    pub async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.0).await?;
        Ok(())
    }

    pub async fn import(&self, manifests: &[Manifest]) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        for manifest in manifests {
            let changed = sqlx::query(
                "INSERT INTO virtual_mcp_servers (name, manifest, source, status, created_at, updated_at)
                 SELECT $1, $2, 'local', 'imported', $3, $3
                 WHERE NOT EXISTS (
                     SELECT 1 FROM virtual_mcp_server_desired WHERE name = $1 AND manifest IS NOT NULL
                 )
                 ON CONFLICT (name) DO UPDATE SET manifest = excluded.manifest, updated_at = excluded.updated_at
                 WHERE virtual_mcp_servers.source = 'local'",
            ).bind(&manifest.metadata.name).bind(serde_json::to_string(manifest)?).bind(Utc::now().to_rfc3339())
                .execute(&mut *transaction).await?;
            ensure!(
                changed.rows_affected() == 1,
                "local manifest {} conflicts with a server managed by another source",
                manifest.metadata.name
            );
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn reserve(&self, manifest: &Manifest, owner: Option<&str>) -> Result<bool> {
        let result = sqlx::query(
            "INSERT INTO virtual_mcp_servers (name, manifest, source, status, created_at, updated_at, management_owner)
             VALUES ($1, $2, 'online', 'provisioning', $3, $3, $4) ON CONFLICT (name) DO NOTHING",
        ).bind(&manifest.metadata.name).bind(serde_json::to_string(manifest)?).bind(Utc::now().to_rfc3339()).bind(owner)
            .execute(&self.0).await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn get(&self, name: &str) -> Result<Option<VirtualServerRecord>> {
        Ok(
            sqlx::query_as("SELECT * FROM virtual_mcp_servers WHERE name = $1")
                .bind(name)
                .fetch_optional(&self.0)
                .await?,
        )
    }

    pub async fn list(&self) -> Result<Vec<VirtualServerRecord>> {
        Ok(
            sqlx::query_as("SELECT * FROM virtual_mcp_servers ORDER BY name")
                .fetch_all(&self.0)
                .await?,
        )
    }

    pub async fn transition(
        &self,
        name: &str,
        from: &str,
        to: &str,
        endpoint: Option<&str>,
    ) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE virtual_mcp_servers SET status = $1, endpoint = $2, updated_at = $3 WHERE name = $4 AND status = $5 AND source = 'online'",
        ).bind(to).bind(endpoint).bind(Utc::now().to_rfc3339()).bind(name).bind(from).execute(&self.0).await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn remove(&self, name: &str) -> Result<()> {
        sqlx::query("DELETE FROM virtual_mcp_servers WHERE name = $1 AND status = 'deleting' AND source = 'online'")
            .bind(name).execute(&self.0).await?;
        Ok(())
    }
}
