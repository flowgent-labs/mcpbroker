use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeTool {
    #[serde(flatten)]
    pub tool: Tool,
    #[serde(default = "enabled")]
    pub exposed: bool,
    #[serde(default = "default_upstream")]
    pub upstream: String,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub parameters: Vec<Parameter>,
    #[serde(default)]
    pub body_content_types: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Parameter {
    pub name: String,
    #[serde(rename = "in")]
    pub location: Location,
    pub style: Option<String>,
    pub explode: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Location {
    Path,
    Query,
    Header,
    Cookie,
    FormData,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "object_schema", alias = "input_schema")]
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
}

pub fn object_schema() -> Value {
    json!({"type":"object","properties":{}})
}
pub(super) fn enabled() -> bool {
    true
}
fn default_upstream() -> String {
    "default".into()
}

pub fn input_validator(
    schema: &serde_json::Value,
    local_only: bool,
) -> anyhow::Result<jsonschema::Validator> {
    let mut options = jsonschema::options();
    if local_only {
        options.with_retriever(LocalSchema);
    }
    options
        .build(schema)
        .map_err(|error| anyhow::anyhow!("{error}"))
}

struct LocalSchema;

impl jsonschema::Retrieve for LocalSchema {
    fn retrieve(
        &self,
        _: &jsonschema::Uri<&str>,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("external proxy input schema references are unsupported".into())
    }
}
