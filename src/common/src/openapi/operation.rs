use std::collections::{BTreeMap, BTreeSet};

use crate::model::{Location, NativeTool, Parameter, Tool};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Map, Value};

use super::{resolve, schema::Schemas};

pub(super) fn convert(
    doc: &Value,
    item: &Value,
    op: &Value,
    id: &str,
    method: &str,
    path: &str,
    v2: bool,
) -> Result<NativeTool> {
    let mut raw = BTreeMap::new();
    for parameter in [item, op]
        .into_iter()
        .flat_map(|entry| entry["parameters"].as_array().into_iter().flatten())
    {
        let parameter = resolve(doc, parameter)?;
        let name = parameter["name"]
            .as_str()
            .context("parameter requires a name")?;
        let location = parameter["in"]
            .as_str()
            .context("parameter requires a location")?;
        raw.insert((location, name), parameter);
    }
    let mut schemas = Schemas {
        doc,
        definitions: Map::new(),
    };
    let mut properties = Map::new();
    let mut required = BTreeSet::new();
    let mut parameters = Vec::new();
    let mut content_types = Vec::new();
    for ((location, name), parameter) in raw {
        let is_required = location == "path" || parameter["required"] == true;
        let schema = if parameter.get("schema").is_some() {
            parameter["schema"].clone()
        } else if v2 {
            let mut schema = parameter.as_object().cloned().unwrap_or_default();
            for field in [
                "name",
                "in",
                "required",
                "collectionFormat",
                "allowEmptyValue",
            ] {
                schema.remove(field);
            }
            Value::Object(schema)
        } else {
            parameter["content"]
                .as_object()
                .and_then(|content| content.values().next())
                .map(|entry| entry["schema"].clone())
                .unwrap_or(json!({}))
        };
        let name = if location == "body" { "body" } else { name };
        let mut schema = schemas.normalize(schema)?;
        if schema.get("description").is_none() {
            if let (Some(schema), Some(description)) =
                (schema.as_object_mut(), parameter.get("description"))
            {
                schema.insert("description".into(), description.clone());
            }
        }
        ensure!(
            properties.insert(name.into(), schema).is_none(),
            "duplicate tool argument {name}"
        );
        if is_required {
            required.insert(name.to_owned());
        }

        let (location, style, explode) = match location {
            "body" => {
                content_types = consumes(doc, op, "application/json");
                continue;
            }
            "path" => (Location::Path, None, None),
            "header" => (Location::Header, None, None),
            "cookie" => (Location::Cookie, None, None),
            "formData" => {
                content_types = consumes(doc, op, "application/x-www-form-urlencoded");
                (Location::FormData, None, None)
            }
            "query" if v2 => {
                let (style, explode) = match parameter["collectionFormat"].as_str() {
                    Some("multi") => ("form", true),
                    Some("ssv") => ("spaceDelimited", false),
                    Some("pipes") => ("pipeDelimited", false),
                    Some("tsv") => ("tabDelimited", false),
                    _ => ("form", false),
                };
                (Location::Query, Some(style.into()), Some(explode))
            }
            "query" => (Location::Query, None, None),
            other => bail!("unsupported parameter location {other}"),
        };
        parameters.push(Parameter {
            name: name.into(),
            location,
            style: parameter["style"].as_str().map(str::to_owned).or(style),
            explode: parameter["explode"].as_bool().or(explode),
        });
    }
    if let Some(body) = op.get("requestBody") {
        let body = resolve(doc, body)?;
        let content = body["content"]
            .as_object()
            .context("requestBody requires media types")?;
        content_types = content.keys().cloned().collect();
        let media = content
            .get("application/json")
            .or_else(|| content.values().next())
            .context("empty requestBody content")?;
        let body_schema = media.get("schema").cloned().unwrap_or_else(|| json!({}));
        ensure!(
            properties
                .insert("body".into(), schemas.normalize(body_schema)?)
                .is_none(),
            "duplicate tool argument body"
        );
        if body["required"] == true {
            required.insert("body".into());
        }
    }
    let mut input_schema = json!({"type":"object","properties":properties});
    if !required.is_empty() {
        input_schema["required"] = json!(required);
    }
    if !schemas.definitions.is_empty() {
        input_schema["$defs"] = Value::Object(schemas.definitions);
    }
    let description = op["summary"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| op["description"].as_str())
        .unwrap_or(id);
    Ok(NativeTool {
        tool: Tool {
            name: String::new(),
            description: description.into(),
            input_schema,
            annotations: Some(
                json!({"readOnlyHint":matches!(method,"get"|"head"|"options"),"destructiveHint":matches!(method,"delete"|"put"|"patch")}),
            ),
        },
        original_operation_id: op["operationId"].as_str().map(str::to_owned),
        exposed: true,
        backend_ref: String::new(),
        method: method.to_ascii_uppercase(),
        path: path.into(),
        parameters,
        body_content_types: content_types,
    })
}

fn consumes(doc: &Value, op: &Value, fallback: &str) -> Vec<String> {
    op["consumes"]
        .as_array()
        .or_else(|| doc["consumes"].as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|| vec![fallback.into()])
}
