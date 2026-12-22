use anyhow::{Context, Result};
use kube::{
    api::{DynamicObject, Patch, PatchParams},
    Api, ResourceExt,
};
use serde_json::{json, Value};

pub(super) async fn update(
    api: &Api<DynamicObject>,
    resource: &DynamicObject,
    generation: i64,
    ready: bool,
    reason: &str,
    message: &str,
    endpoint: Option<String>,
) -> Result<()> {
    let previous = resource.data.get("status").unwrap_or(&Value::Null);
    let state = if ready { "True" } else { "False" };
    let last_transition = previous["conditions"]
        .as_array()
        .and_then(|conditions| {
            conditions
                .iter()
                .find(|entry| entry["type"] == "Ready" && entry["status"] == state)
                .and_then(|entry| entry["lastTransitionTime"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());

    let status = json!({
        "observedGeneration":generation, "endpoint":endpoint.as_deref(),
        "conditions":[{
            "type":"Ready", "status":state, "observedGeneration":generation,
            "reason":reason, "message":message, "lastTransitionTime":last_transition
        }]
    });
    // A null merge-patch member clears the previous endpoint and is omitted after persistence.
    let mut persisted = status.clone();
    if endpoint.is_none() {
        if let Some(object) = persisted.as_object_mut() {
            object.remove("endpoint");
        }
    }
    if previous == &persisted {
        return Ok(());
    }

    let revision = resource
        .resource_version()
        .context("VirtualMCPServer resourceVersion is missing")?;
    let patch = json!({"metadata":{"resourceVersion":revision}, "status":status});
    api.patch_status(
        &resource.name_any(),
        &PatchParams::default(),
        &Patch::Merge(&patch),
    )
    .await?;
    Ok(())
}
