use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};

use crate::model::{Manifest, NativeToolGroup};

use super::{import_document, parse};

pub enum SchemaRoot<'a> {
    Manifest(&'a Path),
    Catalog(&'a Path),
}

impl<'a> SchemaRoot<'a> {
    pub fn file(path: &'a Path) -> Self {
        Self::Manifest(path)
    }

    fn path(&self, path: &Path) -> Result<PathBuf> {
        match self {
            Self::Manifest(manifest) => {
                let sibling = manifest
                    .parent()
                    .context("manifest has no parent")?
                    .join(path);
                if !path.is_absolute() && !sibling.exists() {
                    // The example catalog uses symlinks to the shared manifests and schemas.
                    let target = manifest.canonicalize()?;
                    return Ok(target
                        .parent()
                        .context("manifest has no parent")?
                        .join(path));
                }
                Ok(sibling)
            }
            Self::Catalog(root) => {
                ensure!(
                    path.is_relative(),
                    "managed openapi_path must be relative to broker.manifests_dir"
                );
                let root = root
                    .canonicalize()
                    .context("resolve broker.manifests_dir")?;
                let file = root
                    .join(path)
                    .canonicalize()
                    .with_context(|| format!("resolve openapi_path {}", path.display()))?;
                ensure!(
                    file.starts_with(&root),
                    "openapi_path must stay inside broker.manifests_dir"
                );
                Ok(file)
            }
        }
    }
}

pub fn resolve_manifest(manifest: &mut Manifest, root: &SchemaRoot<'_>) -> Result<()> {
    if !manifest.spec.needs_native_tools() {
        return manifest.validate_resolved();
    }
    manifest.validate()?;
    let spec = &manifest.spec;
    let fallback = [NativeToolGroup {
        backend_ref: "default".into(),
        openapi_path: None,
        expose: None,
    }];
    let groups = spec.native_tool_groups.as_deref().unwrap_or(&fallback);
    let mut tools = Vec::new();
    let mut names = BTreeMap::new();
    for group in groups {
        let name = &group.backend_ref;
        let backend = spec.backend(name).context("unknown OpenAPI backend")?;
        let mut imported = if let Some(path) = group
            .openapi_path
            .as_ref()
            .or(backend.openapi_path.as_ref())
        {
            let path = root.path(path)?;
            ensure!(
                path.is_file(),
                "openapi_path {} is not a file",
                path.display()
            );
            let source = fs::read_to_string(&path)
                .with_context(|| format!("read openapi_path {}", path.display()))?;
            let document =
                parse(&source).with_context(|| format!("parse OpenAPI {}", path.display()))?;
            import_document(&document, Some(&backend.endpoint), name)
                .with_context(|| format!("import OpenAPI {} for backend {name}", path.display()))?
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
