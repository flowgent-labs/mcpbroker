use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{json, Value};
use sqlx::{Any, Transaction};

use crate::model::{redaction, Manifest};

use super::VirtualServerStore;

impl VirtualServerStore {
    pub async fn refresh_catalog(&self) -> Result<()> {
        let mut transaction = self.0.begin().await?;
        let rows = sqlx::query_as::<_, (String, String)>(
            "SELECT name, applied_manifest FROM vms_servers WHERE applied_manifest IS NOT NULL",
        )
        .fetch_all(&mut *transaction)
        .await?;
        for (name, document) in rows {
            let manifest = Manifest::from_stored(serde_json::from_str(&document)?)?;
            sync(&mut transaction, &name, Some(&manifest)).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn inventory(
        &self,
        kind: &str,
        server: &str,
        filter: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Value>> {
        let (table, columns) = match kind {
            "backends" => ("vms_backends", "i.name, i.kind, i.endpoint, i.transport, i.config"),
            "native-tools" => ("vms_native_tools", "i.name, i.backend_name, i.original_operation_id, i.input_schema, i.http_mapping, i.enabled"),
            "virtual-tools" => ("vms_virtual_tools", "i.name, i.namespace, i.description, i.input_schema, i.pipeline, i.enabled"),
            _ => anyhow::bail!("unknown catalog collection"),
        };
        let order = if kind == "virtual-tools" {
            "s.name,i.name,i.namespace"
        } else {
            "s.name,i.name"
        };
        let rows = sqlx::query(&format!(
            "SELECT s.name AS server, {columns} FROM {table} i JOIN vms_servers s ON s.id=i.server_id
             WHERE i.status='active' AND s.applied_manifest IS NOT NULL
             AND ($1 IS NULL OR s.name_key=$1) AND ($2='' OR lower(i.name) LIKE $2)
             ORDER BY {order} LIMIT $3 OFFSET $4"
        )).bind((!server.is_empty()).then_some(server.as_bytes())).bind(filter).bind(limit).bind(offset).fetch_all(&self.0).await?;
        use sqlx::Row;
        rows.into_iter().map(|row| {
            let text = |key: &str| row.try_get::<String, _>(key);
            let optional = |key: &str| row.try_get::<Option<String>, _>(key);
            let doc = |key: &str| -> Result<Value> { Ok(serde_json::from_str(&text(key)?)?) };
            let mut value = match kind {
                "backends" => json!({"kind":text("kind")?, "endpoint":optional("endpoint")?, "transport":optional("transport")?, "status":"configured", "config":doc("config")?}),
                "native-tools" => json!({"backend":text("backend_name")?, "operation_id":optional("original_operation_id")?,
                    "input_schema":doc("input_schema")?, "http_mapping":doc("http_mapping")?, "enabled":row.try_get::<i32,_>("enabled")? != 0}),
                _ => json!({"namespace":text("namespace")?, "description":optional("description")?, "input_schema":doc("input_schema")?,
                    "pipeline":doc("pipeline")?, "enabled":row.try_get::<i32,_>("enabled")? != 0}),
            };
            value["server"] = json!(text("server")?);
            value["name"] = json!(text("name")?);
            Ok(value)
        }).collect()
    }
}

pub(super) async fn sync(
    transaction: &mut Transaction<'_, Any>,
    name: &str,
    manifest: Option<&Manifest>,
) -> Result<()> {
    for table in ["vms_backends", "vms_native_tools", "vms_virtual_tools"] {
        sqlx::query(&format!("UPDATE {table} SET status='inactive',updated_at=CURRENT_TIMESTAMP WHERE server_id=(SELECT id FROM vms_servers WHERE name_key=$1) AND status='active'"))
            .bind(name.as_bytes()).execute(&mut **transaction).await?;
    }
    let Some(manifest) = manifest else {
        return Ok(());
    };
    let mut backends = BTreeMap::new();
    for (name, backend) in &manifest.spec.upstream {
        backends.insert(
            name,
            json!({"kind":"upstream","endpoint":backend.endpoint,"auth":backend.auth}),
        );
    }
    for (name, backend) in &manifest.spec.backends {
        backends.insert(name, serde_json::to_value(backend)?);
    }
    for (backend_name, mut backend) in backends {
        if let Some(config) = backend.as_object_mut() {
            config.remove("openapi");
        }
        redaction::redact(&mut backend);
        sqlx::query("INSERT INTO vms_backends (server_id,name,kind,endpoint,transport,config) SELECT id,$2,$3,$4,$5,$6 FROM vms_servers WHERE name_key=$1
            ON CONFLICT (server_id,name_key) DO UPDATE SET kind=excluded.kind,endpoint=excluded.endpoint,
            transport=excluded.transport,config=excluded.config,status='active',updated_at=CURRENT_TIMESTAMP")
            .bind(name.as_bytes()).bind(backend_name).bind(backend["kind"].as_str())
            .bind(backend["endpoint"].as_str()).bind(backend["transport"].as_str()).bind(backend.to_string())
            .execute(&mut **transaction).await?;
    }
    for tool in &manifest.spec.native_tools {
        let mut mapping = json!({"method":tool.method,"path":tool.path,"parameters":tool.parameters,"body_content_types":tool.body_content_types});
        let mut input = tool.tool.input_schema.clone();
        redaction::redact(&mut mapping);
        redaction::redact(&mut input);
        sqlx::query("INSERT INTO vms_native_tools (server_id,name,backend_name,original_operation_id,input_schema,http_mapping,enabled)
            SELECT id,$2,$3,$4,$5,$6,$7 FROM vms_servers WHERE name_key=$1 ON CONFLICT (server_id,name_key) DO UPDATE SET backend_name=excluded.backend_name,
            original_operation_id=excluded.original_operation_id,input_schema=excluded.input_schema,http_mapping=excluded.http_mapping,
            enabled=excluded.enabled,status='active',updated_at=CURRENT_TIMESTAMP")
            .bind(name.as_bytes()).bind(&tool.tool.name).bind(&tool.backend)
            .bind(&tool.original_operation_id).bind(input.to_string()).bind(mapping.to_string())
            .bind(i32::from(tool.exposed)).execute(&mut **transaction).await?;
    }
    for tool in &manifest.spec.virtual_tools {
        let mut input = tool.tool.input_schema.clone();
        let mut pipeline = serde_json::to_value(&tool.pipeline)?;
        redaction::redact(&mut input);
        redaction::redact(&mut pipeline);
        sqlx::query("INSERT INTO vms_virtual_tools (server_id,name,namespace,description,input_schema,pipeline,enabled)
            SELECT id,$2,$3,$4,$5,$6,$7 FROM vms_servers WHERE name_key=$1
            ON CONFLICT (server_id,namespace_key,name_key) DO UPDATE SET description=excluded.description,
            input_schema=excluded.input_schema,pipeline=excluded.pipeline,enabled=excluded.enabled,status='active',updated_at=CURRENT_TIMESTAMP")
            .bind(name.as_bytes()).bind(&tool.tool.name).bind(tool.namespace.as_deref().unwrap_or("")).bind(&tool.tool.description)
            .bind(input.to_string()).bind(pipeline.to_string()).bind(i32::from(tool.enabled)).execute(&mut **transaction).await?;
    }
    Ok(())
}
