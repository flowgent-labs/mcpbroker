use std::path::PathBuf;

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NativeToolGroup {
    pub backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openapi_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expose: Option<NativeToolExpose>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NativeToolExpose {
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
}

impl NativeToolExpose {
    pub fn validate(&self) -> Result<()> {
        for name in self.includes.iter().chain(&self.excludes) {
            ensure!(
                !name.is_empty()
                    && name.len() <= 64
                    && name.split('_').all(|part| {
                        !part.is_empty()
                            && part
                                .bytes()
                                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
                    }),
                "expose tool {name:?} must use its snake_case name (up to 64 characters)"
            );
        }
        for name in &self.includes {
            ensure!(
                !self.excludes.contains(name),
                "expose includes and excludes both contain {name}"
            );
        }
        Ok(())
    }

    pub(crate) fn allows(&self, name: &str) -> bool {
        let matches = |candidate: &String| candidate == name;
        (self.includes.is_empty() || self.includes.iter().any(matches))
            && !self.excludes.iter().any(matches)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeTool {
    #[serde(flatten)]
    pub tool: Tool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_operation_id: Option<String>,
    #[serde(default = "enabled")]
    pub exposed: bool,
    #[serde(default = "default_backend", alias = "upstream")]
    pub backend: String,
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
fn default_backend() -> String {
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
