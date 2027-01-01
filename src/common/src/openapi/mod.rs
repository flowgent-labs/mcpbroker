mod manifest;
mod operation;
mod schema;

pub use manifest::{assets, resolve_manifest, validate_reference, SchemaRoot};
use operation::convert;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::model::{url, NativeTool};

pub struct Imported {
    pub endpoint: String,
    pub description: String,
    pub tools: Vec<NativeTool>,
}

pub fn import(source: &str, endpoint: Option<&str>) -> Result<Imported> {
    import_document(&parse(source)?, endpoint, "default")
}

pub fn parse(source: &str) -> Result<Value> {
    let mut yaml: serde_yaml::Value = serde_yaml::from_str(source)?;
    yaml.apply_merge()?;
    Ok(serde_json::to_value(yaml)?)
}

pub fn document_endpoint(doc: &Value, endpoint: Option<&str>) -> Result<String> {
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
    Ok(endpoint)
}

pub fn import_document(doc: &Value, endpoint: Option<&str>, backend: &str) -> Result<Imported> {
    let endpoint = document_endpoint(doc, endpoint)?;
    let v2 = doc["swagger"] == "2.0";
    let paths = doc["paths"]
        .as_object()
        .context("OpenAPI paths must be an object")?;
    let mut tools = Vec::new();
    let mut names = BTreeMap::new();
    for (path, item) in paths.iter().filter(|(key, _)| key.starts_with('/')) {
        let item = resolve(doc, item)?;
        for method in [
            "get", "put", "post", "delete", "options", "head", "patch", "trace",
        ] {
            let Some(operation) = item.get(method) else {
                continue;
            };
            ensure!(
                operation.is_object(),
                "OpenAPI operation {method} {path} must be an object"
            );
            let fallback = format!("{method}{}", path.replace('/', "_").replace(['{', '}'], ""));
            let id = match operation.get("operationId") {
                Some(id) => id.as_str().context("operationId must be a string")?,
                None => &fallback,
            };
            let name = tool_name(id)?;
            if let Some(previous) = names.insert(name.clone(), (id.to_owned(), method, path)) {
                anyhow::bail!(
                    "operationId {id:?} ({method} {path}) and {:?} ({} {}) both convert to native tool {name:?}",
                    previous.0, previous.1, previous.2
                );
            }
            let mut tool = convert(doc, item, operation, id, method, path, v2)
                .with_context(|| format!("operation {method} {path}"))?;
            tool.tool.name = name;
            tool.backend_ref = backend.into();
            tools.push(tool);
        }
    }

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

fn tool_name(id: &str) -> Result<String> {
    let mut name = String::new();
    let mut previous: Option<u8> = None;
    let mut bytes = id.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if !byte.is_ascii_alphanumeric() {
            previous = None;
            continue;
        }
        let boundary = match previous {
            None => true,
            Some(prior) => {
                byte.is_ascii_uppercase()
                    && (prior.is_ascii_lowercase()
                        || prior.is_ascii_digit()
                        || bytes.peek().is_some_and(u8::is_ascii_lowercase))
            }
        };
        if boundary && !name.is_empty() {
            name.push('_');
        }
        name.push(char::from(byte.to_ascii_lowercase()));
        previous = Some(byte);
    }
    ensure!(
        (1..=64).contains(&name.len()),
        "operationId {id:?} (original length {}) converts to a tool name of length {}; expected 1 to 64 characters",
        id.chars().count(), name.len()
    );
    Ok(name)
}
