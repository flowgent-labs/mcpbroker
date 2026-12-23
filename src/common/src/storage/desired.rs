use anyhow::Result;
use sqlx::FromRow;

use crate::model::Manifest;

use super::VirtualServerStore;

#[derive(FromRow)]
pub struct DesiredResource {
    pub name: String,
    pub owner: String,
    pub generation: i64,
    document: Option<String>,
}

impl DesiredResource {
    pub fn is_deleted(&self) -> bool {
        self.document.is_none()
    }

    pub fn manifest(&self) -> Result<Option<Manifest>> {
        self.document
            .as_deref()
            .map(|document| Manifest::from_resource(serde_json::from_str(document)?))
            .transpose()
    }
}

impl VirtualServerStore {
    pub async fn desired(&self, name: &str) -> Result<Option<DesiredResource>> {
        Ok(sqlx::query_as(
            "SELECT name, owner, generation, manifest AS document
             FROM virtual_mcp_server_desired WHERE name = $1",
        )
        .bind(name)
        .fetch_optional(&self.0)
        .await?)
    }

    pub async fn all_desired(&self) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT desired.name FROM virtual_mcp_server_desired AS desired
             WHERE desired.manifest IS NOT NULL OR EXISTS (
                 SELECT 1 FROM virtual_mcp_servers AS active
                 WHERE active.name = desired.name AND active.management_owner = desired.owner
             )
             ORDER BY desired.name",
        )
        .fetch_all(&self.0)
        .await?)
    }

    pub async fn set_resource(
        &self,
        manifest: &Manifest,
        owner: &str,
        generation: i64,
        previous_owner: Option<&str>,
    ) -> Result<bool> {
        let result = sqlx::query(
            "INSERT INTO virtual_mcp_server_desired (name, owner, generation, manifest)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (name) DO UPDATE SET owner = excluded.owner,
                 generation = excluded.generation, manifest = excluded.manifest
             WHERE (virtual_mcp_server_desired.owner = excluded.owner
                    AND virtual_mcp_server_desired.manifest IS NOT NULL
                    AND virtual_mcp_server_desired.generation <= excluded.generation)
                OR (virtual_mcp_server_desired.owner = $5
                    AND virtual_mcp_server_desired.manifest IS NULL)",
        )
        .bind(&manifest.metadata.name)
        .bind(owner)
        .bind(generation)
        .bind(serde_json::to_string(manifest)?)
        .bind(previous_owner)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn mark_resource_deleted(&self, name: &str, owner: &str) -> Result<()> {
        sqlx::query(
            "UPDATE virtual_mcp_server_desired SET manifest = NULL
             WHERE name = $1 AND owner = $2",
        )
        .bind(name)
        .bind(owner)
        .execute(&self.0)
        .await?;
        Ok(())
    }
}
