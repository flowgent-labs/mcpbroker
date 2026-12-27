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
            .map(|document| Manifest::from_stored(serde_json::from_str(document)?))
            .transpose()
    }
}

impl VirtualServerStore {
    pub async fn desired(&self, name: &str) -> Result<Option<DesiredResource>> {
        Ok(sqlx::query_as(
            "SELECT name, desired_owner AS owner, desired_generation AS generation, desired_manifest AS document
             FROM vms_servers WHERE name_key = $1 AND desired_owner IS NOT NULL",
        )
        .bind(name.as_bytes())
        .fetch_optional(&self.0)
        .await?)
    }

    pub async fn all_desired(&self) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT name FROM vms_servers
             WHERE desired_owner IS NOT NULL
               AND (desired_manifest IS NOT NULL OR management_owner = desired_owner)
             ORDER BY name",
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
        manifest.validate_resolved()?;
        let result = sqlx::query(
            "INSERT INTO vms_servers (
                 name, desired_owner, desired_generation, desired_manifest, tags, updated_at, created_at
             ) VALUES ($1, $2, $3, $4, $5, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
             ON CONFLICT (name_key) DO UPDATE SET desired_owner = excluded.desired_owner,
                 desired_generation = excluded.desired_generation, desired_manifest = excluded.desired_manifest,
                 tags = CASE WHEN vms_servers.applied_manifest IS NULL
                     THEN excluded.tags ELSE vms_servers.tags END,
                 status = CASE WHEN vms_servers.applied_manifest IS NULL
                     THEN 'pending' ELSE vms_servers.status END,
                 updated_at = excluded.updated_at
             WHERE (vms_servers.applied_manifest IS NULL
                    OR vms_servers.management_owner = excluded.desired_owner)
               AND (vms_servers.desired_owner IS NULL
                    OR (vms_servers.desired_owner = excluded.desired_owner
                        AND vms_servers.desired_manifest IS NOT NULL
                        AND vms_servers.desired_generation <= excluded.desired_generation)
                    OR (vms_servers.desired_owner = $6
                        AND vms_servers.desired_manifest IS NULL
                        AND vms_servers.applied_manifest IS NULL))",
        )
        .bind(&manifest.metadata.name)
        .bind(owner)
        .bind(generation)
        .bind(serde_json::to_string(manifest)?)
        .bind(serde_json::to_string(&manifest.metadata.labels)?)
        .bind(previous_owner)
        .execute(&self.0)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn mark_resource_deleted(&self, name: &str, owner: &str) -> Result<()> {
        sqlx::query(
            "UPDATE vms_servers SET desired_manifest = NULL, updated_at = CURRENT_TIMESTAMP,
                 status = CASE WHEN applied_manifest IS NULL THEN 'deleted' ELSE status END
             WHERE name_key = $1 AND desired_owner = $2",
        )
        .bind(name.as_bytes())
        .bind(owner)
        .execute(&self.0)
        .await?;
        Ok(())
    }
}
