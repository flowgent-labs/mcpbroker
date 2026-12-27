use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{Any, FromRow, Transaction};
use uuid::Uuid;

use super::{catalog, VirtualServerStore};
use crate::model::Manifest;

const INSTANCE_FIELDS: &str =
    "s.name AS server,i.deployer,i.workload_name,i.namespace,i.endpoint,i.status,s.source,s.management_owner,
    CAST(i.started_at AS TEXT) AS started_at,CAST(i.ended_at AS TEXT) AS ended_at";

#[derive(FromRow, Serialize)]
pub struct DeploymentInstance {
    pub id: String,
    pub server: String,
    pub deployer: String,
    pub workload_name: String,
    pub namespace: Option<String>,
    pub endpoint: Option<String>,
    pub status: String,
    pub source: String,
    pub management_owner: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
}

#[derive(FromRow, Serialize)]
pub struct DeploymentEvent {
    pub id: String,
    pub server: String,
    pub workload_name: String,
    pub event_type: String,
    pub message: Option<String>,
    pub created_at: String,
}

impl VirtualServerStore {
    pub async fn deployments(
        &self,
        server: &str,
        status: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<DeploymentInstance>> {
        let id = self.uuid_text("i.id");
        Ok(sqlx::query_as(&format!("SELECT {id} AS id,{INSTANCE_FIELDS} FROM dep_instances i JOIN vms_servers s ON s.id=i.server_id
            WHERE ($1 IS NULL OR s.name_key=$1) AND ($2='' OR i.status=$2) ORDER BY i.updated_at DESC,i.id DESC LIMIT $3 OFFSET $4"))
            .bind((!server.is_empty()).then_some(server.as_bytes())).bind(status).bind(limit).bind(offset).fetch_all(&self.0).await?)
    }

    pub async fn deployment_events(
        &self,
        server: &str,
        kind: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<DeploymentEvent>> {
        let id = self.uuid_text("e.id");
        let created = self.time_key("e.created_at");
        Ok(sqlx::query_as(&format!("SELECT {id} AS id,s.name AS server,i.workload_name,e.event_type,e.message,
            CAST(e.created_at AS TEXT) AS created_at FROM dep_events e
            JOIN dep_instances i ON i.id=e.instance_id JOIN vms_servers s ON s.id=i.server_id
            WHERE ($1 IS NULL OR s.name_key=$1) AND ($2='' OR e.event_type=$2) ORDER BY {created} DESC,e.id DESC LIMIT $3 OFFSET $4"))
            .bind((!server.is_empty()).then_some(server.as_bytes())).bind(kind).bind(limit).bind(offset).fetch_all(&self.0).await?)
    }

    pub async fn deployment(&self, id: &str) -> Result<Option<DeploymentInstance>> {
        if Uuid::parse_str(id).is_err() {
            return Ok(None);
        }
        let selected_id = self.uuid_text("i.id");
        let parameter = self.uuid_parameter("$1");
        Ok(sqlx::query_as(&format!(
            "SELECT {selected_id} AS id,{INSTANCE_FIELDS} FROM dep_instances i
            JOIN vms_servers s ON s.id=i.server_id WHERE i.id={parameter}"
        ))
        .bind(id)
        .fetch_optional(&self.0)
        .await?)
    }

    pub async fn record_deployment(&self, input: DeploymentUpdate<'_>) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        let previous = sqlx::query_scalar::<_, String>(
            "SELECT i.status FROM dep_instances i JOIN vms_servers s ON s.id=i.server_id
            WHERE s.name_key=$1 AND i.deployer_key=$2 AND i.workload_name_key=$3",
        )
        .bind(input.server.as_bytes())
        .bind(input.deployer.as_bytes())
        .bind(input.workload.as_bytes())
        .fetch_optional(&mut *transaction)
        .await?;
        let returned_id = self.uuid_text("id");
        let id = sqlx::query_scalar::<_, String>(&format!("INSERT INTO dep_instances
            (server_id,deployer,workload_name,namespace,endpoint,status,started_at,ended_at)
            SELECT id,$1,$2,$3,$4,$5,CASE WHEN $5='running' THEN CURRENT_TIMESTAMP END,
              CASE WHEN $5 IN ('stopped','deleted','failed') THEN CURRENT_TIMESTAMP END FROM vms_servers WHERE name_key=$6
            ON CONFLICT (server_id,deployer_key,workload_name_key) DO UPDATE SET namespace=excluded.namespace,
              endpoint=excluded.endpoint,status=excluded.status,updated_at=CURRENT_TIMESTAMP,
              started_at=CASE WHEN excluded.status='running' AND dep_instances.status<>'running'
                THEN CURRENT_TIMESTAMP ELSE dep_instances.started_at END,
              ended_at=CASE WHEN excluded.status IN ('stopped','deleted','failed') THEN CURRENT_TIMESTAMP END
            RETURNING {returned_id}"))
            .bind(input.deployer).bind(input.workload).bind(input.namespace)
            .bind(input.endpoint).bind(input.status).bind(input.server.as_bytes()).fetch_one(&mut *transaction).await?;
        if let Some(event) = input
            .event
            .filter(|_| previous.as_deref() != Some(input.status))
        {
            let instance_id = self.uuid_parameter("$1");
            sqlx::query(&format!(
                "INSERT INTO dep_events (instance_id,event_type,message) VALUES ({instance_id},$2,$3)",
            ))
            .bind(&id)
            .bind(event)
            .bind(input.message)
            .execute(&mut *transaction)
            .await?;
        }
        if matches!(input.status, "failed" | "running" | "deleted")
            || input.event == Some("manual_stop")
        {
            alert(
                &mut transaction,
                "deployment_failed",
                &id,
                input.status == "failed",
                "Broker workload failed",
            )
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn audit(
        &self,
        actor: Option<&str>,
        action: &str,
        resource: &str,
        status: &str,
    ) -> Result<()> {
        sqlx::query("INSERT INTO aud_events (actor,action,resource_type,resource_id,status) VALUES ($1,$2,'virtual_mcp_server',$3,$4)")
            .bind(actor).bind(action).bind(resource).bind(status).execute(&self.0).await?;
        Ok(())
    }

    pub async fn audit_events(
        &self,
        resource: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Value>> {
        let id = self.uuid_text("id");
        let created = self.time_key("created_at");
        let rows = sqlx::query_as::<_, (String, Option<String>, String, String, String, String)>(&format!(
            "SELECT {id},actor,action,resource_id,status,CAST(created_at AS TEXT) FROM aud_events
             WHERE ($1 IS NULL OR resource_id_key=$1) ORDER BY {created} DESC,id DESC LIMIT $2 OFFSET $3",
        ))
        .bind((!resource.is_empty()).then_some(resource.as_bytes()))
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.0)
        .await?;
        Ok(rows.into_iter().map(|(id,actor,action,resource,status,created)| json!({
            "id":id,"actor":actor,"action":action,"resource_id":resource,"status":status,"created_at":created
        })).collect())
    }

    pub async fn alerts(&self, status: &str, limit: i64, offset: i64) -> Result<Vec<Value>> {
        let id = self.uuid_text("id");
        let triggered = self.time_key("triggered_at");
        let rows = sqlx::query_as::<_, (String, String, String, String, String, String, Option<String>)>(&format!(
            "SELECT {id},rule_name,severity,message,status,CAST(triggered_at AS TEXT),CAST(resolved_at AS TEXT)
             FROM obs_events WHERE ($1='' OR status=$1) ORDER BY {triggered} DESC,id DESC LIMIT $2 OFFSET $3"))
            .bind(status).bind(limit).bind(offset).fetch_all(&self.0).await?;
        Ok(rows.into_iter().map(|(id,rule,severity,message,status,triggered,resolved)| json!({
            "id":id,"rule_name":rule,"severity":severity,"message":message,"status":status,
            "triggered_at":triggered,"resolved_at":resolved
        })).collect())
    }

    pub async fn dashboard_counts(&self) -> Result<(i64, i64, i64)> {
        Ok(sqlx::query_as("SELECT (SELECT COUNT(*) FROM vms_servers WHERE applied_manifest IS NOT NULL),
            (SELECT COUNT(*) FROM dep_instances WHERE status='running'),(SELECT COUNT(*) FROM obs_events WHERE status='firing')")
            .fetch_one(&self.0).await?)
    }

    pub async fn stage_console(
        &self,
        name: &str,
        expected: i64,
        manifest: &Manifest,
    ) -> Result<Option<i64>> {
        Ok(sqlx::query_scalar("UPDATE vms_servers SET desired_manifest=$2,desired_owner='console',
            desired_generation=$3+1,updated_at=CURRENT_TIMESTAMP
            WHERE name_key=$1 AND source='online' AND management_owner IS NULL
            AND applied_manifest IS NOT NULL AND status NOT IN ('deleting','delete_failed')
            AND (desired_owner IS NULL OR desired_owner='console') AND COALESCE(desired_generation,0)=$3
            RETURNING desired_generation")
            .bind(name.as_bytes()).bind(serde_json::to_string(manifest)?).bind(expected)
            .fetch_optional(&self.0).await?)
    }

    pub async fn suspend(&self, name: &str, suspended: bool) -> Result<()> {
        sqlx::query("UPDATE vms_servers SET suspended=$2, status=$3, endpoint=NULL,updated_at=CURRENT_TIMESTAMP WHERE name_key=$1")
            .bind(name.as_bytes()).bind(i32::from(suspended)).bind(if suspended { "pending" } else { "provisioning" })
            .execute(&self.0).await?;
        Ok(())
    }

    pub async fn claim_console(&self, name: &str, generation: i64) -> Result<bool> {
        let result = sqlx::query("UPDATE vms_servers SET attempted_generation=$2,status='provisioning',endpoint=NULL,updated_at=CURRENT_TIMESTAMP
            WHERE name_key=$1 AND desired_owner='console' AND desired_generation=$2 AND suspended=0")
            .bind(name.as_bytes()).bind(generation).execute(&self.0).await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn finish_console(
        &self,
        manifest: &Manifest,
        generation: i64,
        endpoint: &str,
    ) -> Result<()> {
        let name = &manifest.metadata.name;
        let mut transaction = self.0.begin().await?;
        let result = sqlx::query("UPDATE vms_servers SET applied_manifest=$2,applied_generation=$3,
            endpoint=$4,status='ready',tags=$5,updated_at=CURRENT_TIMESTAMP WHERE name_key=$1 AND desired_owner='console'
            AND desired_generation=$3 AND suspended=0")
            .bind(name.as_bytes()).bind(serde_json::to_string(manifest)?).bind(generation).bind(endpoint)
            .bind(serde_json::to_string(&manifest.metadata.labels)?)
            .execute(&mut *transaction).await?;
        anyhow::ensure!(
            result.rows_affected() == 1,
            "console revision changed while starting the workload"
        );
        catalog::sync(&mut transaction, name, Some(manifest)).await?;
        transaction.commit().await?;
        Ok(())
    }
}

pub struct DeploymentUpdate<'a> {
    pub server: &'a str,
    pub deployer: &'a str,
    pub workload: &'a str,
    pub namespace: Option<&'a str>,
    pub endpoint: Option<&'a str>,
    pub status: &'a str,
    pub event: Option<&'a str>,
    pub message: Option<&'a str>,
}

pub(super) async fn alert(
    transaction: &mut Transaction<'_, Any>,
    rule: &str,
    resource: &str,
    firing: bool,
    message: &str,
) -> Result<()> {
    if firing {
        sqlx::query("INSERT INTO obs_events (rule_name,resource_id,severity,message,status)
            VALUES ($1,$2,'warning',$3,'firing') ON CONFLICT (rule_name_key,resource_id_key) WHERE status='firing' DO NOTHING")
            .bind(rule).bind(resource).bind(message)
            .execute(&mut **transaction).await?;
    } else {
        sqlx::query("UPDATE obs_events SET status='resolved',resolved_at=CURRENT_TIMESTAMP,updated_at=CURRENT_TIMESTAMP
            WHERE rule_name_key=$1 AND resource_id_key=$2 AND status='firing'")
            .bind(rule.as_bytes()).bind(resource.as_bytes()).execute(&mut **transaction).await?;
    }
    Ok(())
}
