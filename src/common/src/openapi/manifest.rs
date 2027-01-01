use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use serde_json::Value;

use crate::model::{Manifest, NativeToolGroup};

use super::{import_document, parse};

pub struct SchemaRoot<'a>(pub &'a Path);

/// List schema assets without parsing them. Deployers copy these files unchanged.
pub fn assets(root: &Path) -> Result<Vec<PathBuf>> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut directories = vec![root.to_owned()];
    let mut files = Vec::new();
    let mut visited = BTreeSet::new();
    while let Some(directory) = directories.pop() {
        if !visited.insert(directory.canonicalize()?) {
            continue;
        }
        for entry in fs::read_dir(&directory)
            .with_context(|| format!("scan OpenAPI catalog {}", directory.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                directories.push(path);
            } else if path.is_file()
                && path
                    .extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| matches!(value, "yaml" | "yml" | "json"))
                && !entry
                    .file_name()
                    .to_string_lossy()
                    .contains(".virtualmcpserver.")
            {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

pub fn validate_reference(reference: &str) -> Result<()> {
    ensure!(
        !reference.trim().is_empty()
            && reference.len() <= 256
            && !reference.contains(['/', '\\', '\0', '\r', '\n'])
            && !matches!(reference, "." | ".."),
        "openapiRef must be a file stem or document name"
    );
    Ok(())
}

fn document(files: &[PathBuf], reference: &str) -> Result<Value> {
    validate_reference(reference)?;
    let mut matches = files
        .iter()
        .filter(|path| path.file_stem().is_some_and(|stem| stem == reference));
    if let Some(path) = matches.next() {
        ensure!(
            matches.next().is_none(),
            "duplicate OpenAPI file stem {reference:?}"
        );
        return parse(&fs::read_to_string(path)?)
            .with_context(|| format!("parse OpenAPI {}", path.display()));
    }
    let mut found = None;
    for path in files {
        let source = fs::read_to_string(path)?;
        if let Ok(value) = parse(&source) {
            if (value.get("openapi").is_some() || value.get("swagger").is_some())
                && (value["x-mcpbroker-name"].as_str() == Some(reference)
                    || value["info"]["title"].as_str() == Some(reference))
            {
                ensure!(
                    found.is_none(),
                    "duplicate OpenAPI document name {reference:?}"
                );
                found = Some(value);
            }
        }
    }
    found.with_context(|| format!("openapiRef {reference:?} is missing from broker.manifests_dir"))
}

pub fn resolve_manifest(manifest: &mut Manifest, root: &SchemaRoot<'_>) -> Result<()> {
    if !manifest.spec.needs_native_tools() {
        return manifest.validate_resolved();
    }
    manifest.validate()?;
    let spec = &manifest.spec;
    let fallback = [NativeToolGroup {
        backend_ref: "default".into(),
        openapi_ref: None,
        expose: None,
    }];
    let groups = spec.native_tool_groups.as_deref().unwrap_or(&fallback);
    let mut tools = Vec::new();
    let mut names = BTreeMap::new();
    let files = assets(root.0)?;
    let mut documents = BTreeMap::new();
    for group in groups {
        let name = &group.backend_ref;
        let backend = spec.backend(name).context("unknown OpenAPI backend")?;
        let mut imported =
            if let Some(path) = group.openapi_ref.as_ref().or(backend.openapi_ref.as_ref()) {
                if !documents.contains_key(path) {
                    documents.insert(path.clone(), document(&files, path)?);
                }
                import_document(&documents[path], Some(&backend.endpoint), name)
                    .with_context(|| format!("import OpenAPI {path:?} for backend {name}"))?
            } else {
                let doc = backend.openapi.as_ref().with_context(|| {
                    format!("nativeTools backend {name} requires an OpenAPI schema")
                })?;
                import_document(doc, Some(&backend.endpoint), name)
                    .with_context(|| format!("import OpenAPI for backend {name}"))?
            };
        let expose = group.expose.as_ref().or(spec.expose.as_ref());
        for tool in &mut imported.tools {
            let tool_name = &tool.tool.name;
            if let Some(previous) = names.insert(tool_name.clone(), name) {
                anyhow::bail!("native tool {tool_name:?} is defined by both {previous} and {name}");
            }
            tool.exposed = expose.is_none_or(|rules| rules.allows(tool_name));
        }
        tools.extend(imported.tools);
    }
    manifest.spec.native_tools = tools;
    manifest.validate_resolved()
}
