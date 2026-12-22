use std::collections::BTreeMap;

use anyhow::Result;
use mcp_broker_common::model::Tool;
use serde_json::{Map, Value};

pub(crate) struct InputSchemas(BTreeMap<String, jsonschema::Validator>);

impl InputSchemas {
    pub(crate) fn new<'a>(tools: impl Iterator<Item = &'a Tool>) -> Result<Self> {
        let schemas = tools
            .map(|tool| {
                let validator = jsonschema::validator_for(&tool.input_schema)
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
                Ok((tool.name.clone(), validator))
            })
            .collect::<Result<_>>()?;
        Ok(Self(schemas))
    }

    pub(crate) fn arguments(
        &self,
        tool: &Tool,
        mut arguments: Map<String, Value>,
    ) -> Result<Map<String, Value>> {
        if let Some(properties) = tool.input_schema["properties"].as_object() {
            for (name, schema) in properties {
                if let Some(default) = schema.get("default") {
                    arguments
                        .entry(name.clone())
                        .or_insert_with(|| default.clone());
                }
            }
        }
        let value = Value::Object(arguments);
        self.0[&tool.name]
            .validate(&value)
            .map_err(|error| anyhow::anyhow!("invalid arguments: {error}"))?;
        Ok(value.as_object().cloned().unwrap_or_default())
    }
}
