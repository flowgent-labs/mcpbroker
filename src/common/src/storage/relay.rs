use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;

use crate::{config::TransportKind, model::validate_name};

use super::{operations::alert, VirtualServerStore};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayHeartbeat {
    pub transport: String,
    pub kind: TransportKind,
    pub role: String,
    pub node_id: String,
    pub endpoint: Option<String>,
}

#[derive(FromRow, Serialize)]
pub struct RelayNode {
    pub transport: String,
    pub node_id: String,
    pub role: String,
    pub endpoint: Option<String>,
    pub status: String,
    pub last_heartbeat_at: String,
}

impl VirtualServerStore {
    pub async fn relay_transport(
        &self,
        name: &str,
        kind: TransportKind,
        config: Option<Value>,
    ) -> Result<String> {
        validate_name(name)?;
        let kind = if kind == TransportKind::File {
            "FILE"
        } else {
            "CONNECT"
        };
        let document = config.map(|mut value| {
            crate::model::redaction::redact(&mut value);
            value.to_string()
        });
        let returned_id = self.uuid_text("id");
        let id = sqlx::query_scalar(&format!("INSERT INTO rly_transports (name,kind,config)
            VALUES ($1,$2,COALESCE($3,'{{}}'))
            ON CONFLICT (name_key) DO UPDATE SET config=COALESCE($3,rly_transports.config),
              kind=CASE WHEN $3 IS NOT NULL THEN excluded.kind ELSE rly_transports.kind END,updated_at=CURRENT_TIMESTAMP
            WHERE rly_transports.kind=excluded.kind OR $3 IS NOT NULL RETURNING {returned_id}"))
            .bind(name).bind(kind).bind(document)
            .fetch_optional(&self.0).await?;
        id.ok_or_else(|| {
            anyhow::anyhow!("relay transport kind does not match the registered transport")
        })
    }

    pub async fn heartbeat(&self, beat: RelayHeartbeat, expires_unix: i64) -> Result<()> {
        validate_name(&beat.node_id)?;
        ensure!(
            matches!(beat.role.as_str(), "bridge" | "server"),
            "invalid relay role"
        );
        let transport = self
            .relay_transport(&beat.transport, beat.kind, None)
            .await?;
        let endpoint = beat
            .endpoint
            .map(|url| -> Result<String> {
                let mut url = crate::model::url(&url)?;
                url.set_query(None);
                Ok(url.to_string())
            })
            .transpose()?;
        let mut transaction = self.0.begin().await?;
        let returned_id = self.uuid_text("id");
        let transport_id = self.uuid_parameter("$1");
        let id = sqlx::query_scalar::<_, String>(&format!("INSERT INTO rly_nodes
            (transport_id,role,node_id,endpoint,expires_unix,status) VALUES ({transport_id},$2,$3,$4,$5,'online')
            ON CONFLICT (transport_id,role_key,node_id_key) DO UPDATE SET endpoint=excluded.endpoint,expires_unix=excluded.expires_unix,
            last_heartbeat_at=CURRENT_TIMESTAMP,updated_at=CURRENT_TIMESTAMP,status='online' RETURNING {returned_id}"))
            .bind(&transport).bind(&beat.role).bind(&beat.node_id)
            .bind(endpoint).bind(expires_unix).fetch_one(&mut *transaction).await?;
        alert(
            &mut transaction,
            "relay_node_offline",
            &id,
            false,
            "Relay heartbeat expired",
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn expire_relay_nodes(&self, now: i64) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        let returned_id = self.uuid_text("id");
        let ids = sqlx::query_scalar::<_, String>(&format!(
            "UPDATE rly_nodes SET status='offline',updated_at=CURRENT_TIMESTAMP
            WHERE status='online' AND expires_unix <= $1 RETURNING {returned_id}",
        ))
        .bind(now)
        .fetch_all(&mut *transaction)
        .await?;
        for id in ids {
            alert(
                &mut transaction,
                "relay_node_offline",
                &id,
                true,
                "Relay heartbeat expired",
            )
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn relay_nodes(
        &self,
        transport: &str,
        status: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<RelayNode>> {
        Ok(sqlx::query_as("SELECT t.name AS transport,n.node_id,n.role,n.endpoint,n.status,
            CAST(n.last_heartbeat_at AS TEXT) AS last_heartbeat_at FROM rly_nodes n JOIN rly_transports t ON n.transport_id=t.id
            WHERE ($1 IS NULL OR t.name_key=$1) AND ($2='' OR n.status=$2) ORDER BY t.name,n.role,n.node_id LIMIT $3 OFFSET $4")
            .bind((!transport.is_empty()).then_some(transport.as_bytes())).bind(status).bind(limit).bind(offset).fetch_all(&self.0).await?)
    }

    pub async fn relay_transports(&self) -> Result<Vec<Value>> {
        let rows = sqlx::query_as::<_, (String, String, String, String)>("SELECT t.name,t.kind,t.config,
            CASE WHEN EXISTS (SELECT 1 FROM rly_nodes n WHERE n.transport_id=t.id AND n.status='online') THEN 'active'
                 WHEN EXISTS (SELECT 1 FROM rly_nodes n WHERE n.transport_id=t.id) THEN 'error' ELSE t.status END AS status
            FROM rly_transports t ORDER BY t.name").fetch_all(&self.0).await?;
        rows.into_iter().map(|(name,kind,config,status)| Ok(serde_json::json!({
            "name":name,"kind":kind,"config":serde_json::from_str::<Value>(&config)?,"status":status
        }))).collect()
    }

    pub async fn relay_queue_alert(&self, firing: bool) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        alert(
            &mut transaction,
            "relay_queue_backlog",
            "relay",
            firing,
            "Relay queue lag exceeded the configured byte limit",
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}
