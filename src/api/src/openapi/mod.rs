mod operation;
mod schema;

use operation::convert;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use mcp_broker_common::model::{url, NativeTool};

pub struct Imported {
    pub endpoint: String,
    pub description: String,
    pub tools: Vec<NativeTool>,
}

pub fn import(source: &str, endpoint: Option<&str>) -> Result<Imported> {
    let mut yaml: serde_yaml::Value = serde_yaml::from_str(source)?;
    yaml.apply_merge()?;
    let doc = serde_json::to_value(yaml)?;
    let v2 = doc["swagger"] == "2.0";
    ensure!(
        v2 || doc["openapi"]
            .as_str()
            .is_some_and(|version| version.starts_with("3.")),
        "expected OpenAPI 2.0 or 3.x"
    );
    let endpoint = match endpoint.filter(|s| !s.is_empty()) {
        Some(endpoint) => url(endpoint)?.to_string(),
        None if v2 => {
            let host = doc["host"]
                .as_str()
                .context("Swagger host or endpoint override is required")?;
            let scheme = doc["schemes"][0].as_str().unwrap_or("https");
            let base = doc["basePath"].as_str().unwrap_or("");
            url(&format!("{scheme}://{host}{base}"))?.to_string()
        }
        None => {
            let server = &doc["servers"][0];
            let mut endpoint = server["url"]
                .as_str()
                .context("an absolute OpenAPI server URL or endpoint override is required")?
                .to_owned();
            if let Some(vars) = server["variables"].as_object() {
                for (key, var) in vars {
                    let default = var["default"]
                        .as_str()
                        .with_context(|| format!("server variable {key} requires a default"))?;
                    endpoint = endpoint.replace(&format!("{{{key}}}"), default);
                }
            }
            url(&endpoint)?.to_string()
        }
    };
    let paths = doc["paths"]
        .as_object()
        .context("OpenAPI paths must be an object")?;
    let mut entries = Vec::new();
    for (path, item) in paths.iter().filter(|(key, _)| key.starts_with('/')) {
        let item = resolve(&doc, item)?;
        for method in [
            "get", "put", "post", "delete", "options", "head", "patch", "trace",
        ] {
            if !item[method].is_object() {
                continue;
            }
            let operation = &item[method];
            let fallback = format!("{method}{}", path.replace('/', "_").replace(['{', '}'], ""));
            let id = operation["operationId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&fallback);
            let tool = convert(&doc, item, operation, id, method, path, v2)
                .with_context(|| format!("operation {method} {path}"))?;
            entries.push((id.to_owned(), tool));
        }
    }

    let mut counts = BTreeMap::new();
    for (_, tool) in &entries {
        *counts
            .entry(tool.tool.name.to_ascii_lowercase())
            .or_insert(0) += 1;
    }
    let mut collisions = BTreeMap::new();
    for (id, tool) in &mut entries {
        let lower = tool.tool.name.to_ascii_lowercase();
        if counts[&lower] > 1 {
            let index = collisions.entry(lower).or_insert(0);
            *index += 1;
            let suffix = hash(&format!("{id}#{index}"));
            tool.tool.name.truncate(tool.tool.name.len().min(119));
            tool.tool.name.push_str(&format!("_{suffix}"));
        }
    }
    let mut tools: Vec<_> = entries.into_iter().map(|(_, tool)| tool).collect();
    tools.sort_by(|a, b| a.tool.name.cmp(&b.tool.name));
    ensure!(!tools.is_empty(), "OpenAPI document has no HTTP operations");
    Ok(Imported {
        endpoint,
        description: doc["info"]["description"]
            .as_str()
            .unwrap_or_default()
            .into(),
        tools,
    })
}

fn resolve<'a>(doc: &'a Value, mut node: &'a Value) -> Result<&'a Value> {
    let mut visited = BTreeSet::new();
    while let Some(reference) = node["$ref"].as_str() {
        ensure!(
            visited.insert(reference),
            "cyclic OpenAPI reference {reference}"
        );
        let reference = reference
            .strip_prefix('#')
            .context("bundle external OpenAPI references before importing")?;
        node = doc
            .pointer(reference)
            .with_context(|| format!("unresolved OpenAPI reference #{reference}"))?;
    }
    Ok(node)
}

fn hash(value: &str) -> String {
    Sha256::digest(value.as_bytes())[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn tool_name(id: &str) -> String {
    let mut name = String::new();
    let mut uppercase = true;
    let mut previous = ' ';
    for c in id.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(
                if uppercase || (c.is_ascii_uppercase() && previous.is_ascii_lowercase()) {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                },
            );
            uppercase = false;
            previous = c;
        } else {
            uppercase = true;
        }
    }
    if name.is_empty() || name.as_bytes()[0].is_ascii_digit() {
        name.insert(0, '_');
    }
    if name.len() > 125 {
        name.truncate(116);
        name.push_str(&format!("_{}", hash(id)));
    }
    name
}
