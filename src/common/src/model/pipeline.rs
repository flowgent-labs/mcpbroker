use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    manifest::ManifestSpec,
    tool::{enabled, Tool},
};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VirtualTool {
    #[serde(flatten)]
    pub tool: Tool,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub pipeline: Vec<Step>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub kind: StepKind,
    pub spec: StepSpec,
    pub require: Option<Require>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Call,
    Http,
    Jq,
    Foreach,
    Emit,
    Return,
    Command,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct StepSpec {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub parse: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub args: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub upstream: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub query: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub body: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expr: String,
    #[serde(rename = "in", skip_serializing_if = "String::is_empty")]
    pub items: String,
    #[serde(rename = "as", skip_serializing_if = "String::is_empty")]
    pub item_name: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub concurrency: Value,
    #[serde(skip_serializing_if = "is_false")]
    pub preserve_order: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub on_missing: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pipeline: Vec<Step>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shell: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub output: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pool: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub retry: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Require {
    pub non_empty: bool,
    pub field: String,
    pub message: String,
}

fn is_false(value: &bool) -> bool {
    !value
}
pub(super) fn validate_pipeline(
    manifest: &ManifestSpec,
    steps: &[Step],
    nested: bool,
    depth: usize,
) -> Result<()> {
    ensure!(depth <= 16, "pipeline nesting exceeds 16");
    let terminal = if nested {
        StepKind::Emit
    } else {
        StepKind::Return
    };
    ensure!(
        steps.last().is_some_and(|step| step.kind == terminal),
        "pipeline requires a final {}",
        if nested { "emit" } else { "return" }
    );
    let mut ids = BTreeSet::new();
    for (index, step) in steps.iter().enumerate() {
        ensure!(
            !step.id.is_empty()
                && step.id != "input"
                && !step.id.contains('.')
                && ids.insert(&step.id),
            "invalid or duplicate step ID {}",
            step.id
        );
        match step.kind {
            StepKind::Call => ensure!(
                manifest
                    .native_tools
                    .iter()
                    .any(|tool| tool.tool.name == step.spec.tool),
                "unknown native tool {}",
                step.spec.tool
            ),
            StepKind::Http => {
                ensure!(
                    manifest.upstream.contains_key(&step.spec.upstream),
                    "unknown HTTP upstream {}",
                    step.spec.upstream
                );
                ensure!(
                    matches!(step.spec.pool.as_str(), "" | "default")
                        || manifest
                            .middleware
                            .http_client_pool
                            .contains_key(&step.spec.pool),
                    "unknown HTTP pool {}",
                    step.spec.pool
                );
                ensure!(
                    matches!(step.spec.retry.as_str(), "" | "default")
                        || manifest.middleware.retry.contains_key(&step.spec.retry),
                    "unknown HTTP retry policy {}",
                    step.spec.retry
                );
                if let Some(policy) = manifest.middleware.retry.get(&step.spec.retry) {
                    ensure!(
                        policy.max_retries == 0
                            || policy
                                .methods
                                .iter()
                                .any(|method| method.eq_ignore_ascii_case(&step.spec.method)),
                        "HTTP retry policy {} excludes {}",
                        step.spec.retry,
                        step.spec.method
                    );
                }
            }
            StepKind::Jq => ensure!(!step.spec.expr.is_empty(), "jq expression is required"),
            StepKind::Foreach => validate_pipeline(manifest, &step.spec.pipeline, true, depth + 1)?,
            StepKind::Command => {
                ensure!(
                    manifest.command_relay_endpoint.is_some(),
                    "command_relay_endpoint is required"
                );
                ensure!(
                    !step.spec.command.is_empty()
                        && matches!(step.spec.mode.as_str(), "" | "jsonrpc2"),
                    "command requires an approved name and JSON-RPC relay mode"
                );
            }
            StepKind::Emit | StepKind::Return
                if step.kind != terminal || index + 1 != steps.len() =>
            {
                bail!("invalid pipeline terminal step {}", step.id)
            }
            _ => (),
        }
    }
    Ok(())
}
