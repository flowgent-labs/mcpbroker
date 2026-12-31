use std::{collections::BTreeSet, path::Path};

use anyhow::{ensure, Context, Result};

use crate::model::{Manifest, NamespaceSeparator};

use super::VirtualServerStore;

pub async fn import_manifests(
    store: &VirtualServerStore,
    directory: &Path,
    separator: NamespaceSeparator,
) -> Result<()> {
    let mut manifests = Vec::new();
    let mut names = BTreeSet::new();
    let metadata = tokio::fs::metadata(directory)
        .await
        .with_context(|| format!("scan manifest directory {}", directory.display()))?;
    let mut paths = Vec::new();
    if metadata.is_dir() {
        let mut entries = tokio::fs::read_dir(directory).await?;
        while let Some(file) = entries.next_entry().await? {
            let path = file.path();
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext, "yaml" | "yml" | "json"))
                && tokio::fs::metadata(&path).await?.is_file()
            {
                paths.push(path);
            }
        }
    } else {
        ensure!(
            metadata.is_file(),
            "{} must be a manifest file or directory",
            directory.display()
        );
        paths.push(directory.to_owned());
    }
    paths.sort();
    for path in paths {
        let source = tokio::fs::read_to_string(&path).await?;
        if metadata.is_dir() {
            let document: serde_yaml::Value = serde::Deserialize::deserialize(
                serde_yaml::Deserializer::from_str(&source)
                    .into_iter()
                    .next()
                    .context("empty catalog file")?,
            )
            .with_context(|| format!("read catalog file {}", path.display()))?;
            if document.get("openapi").is_some() || document.get("swagger").is_some() {
                continue;
            }
        }
        for manifest in Manifest::parse_documents(&source)? {
            manifest
                .validate_routing(separator)
                .with_context(|| format!("validate routing in {}", path.display()))?;
            ensure!(
                names.insert(manifest.metadata.name.clone()),
                "duplicate local manifest {}",
                manifest.metadata.name
            );
            if let Some(manifest) = new_definition(store, manifest).await? {
                manifests.push(manifest);
            }
        }
    }
    manifests.sort_by(|a, b| a.metadata.name.cmp(&b.metadata.name));
    store.import(&manifests).await?;
    tracing::info!(count = manifests.len(), directory = %directory.display(), "imported local manifests");
    Ok(())
}

pub async fn read_manifests(path: &Path) -> Result<Vec<Manifest>> {
    let source = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("read {}", path.display()))?;
    Manifest::parse_documents(&source).with_context(|| format!("validate {}", path.display()))
}

async fn new_definition(
    store: &VirtualServerStore,
    manifest: Manifest,
) -> Result<Option<Manifest>> {
    let name = &manifest.metadata.name;
    if let Some(record) = store.get(name).await? {
        ensure!(
            record.source == "local",
            "local manifest {name} conflicts with a server managed by another source"
        );
        if record.manifest()?.matches_definition(&manifest)? {
            return Ok(None);
        }
    }
    Ok(Some(manifest))
}
