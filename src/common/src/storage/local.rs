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
    let mut entries = tokio::fs::read_dir(directory)
        .await
        .with_context(|| format!("scan manifest directory {}", directory.display()))?;
    while let Some(file) = entries.next_entry().await? {
        let path = file.path();
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext, "yaml" | "yml" | "json"))
        {
            continue;
        }
        if !tokio::fs::metadata(&path)
            .await
            .with_context(|| format!("inspect manifest {}", path.display()))?
            .is_file()
        {
            continue;
        }
        let source = tokio::fs::read_to_string(&path)
            .await
            .with_context(|| format!("read {}", path.display()))?;
        for manifest in Manifest::parse_documents(&source)
            .with_context(|| format!("validate {}", path.display()))?
        {
            manifest
                .validate_routing(separator)
                .with_context(|| format!("validate routing in {}", path.display()))?;
            ensure!(
                names.insert(manifest.metadata.name.clone()),
                "duplicate local manifest {}",
                manifest.metadata.name
            );
            manifests.push(manifest);
        }
    }
    manifests.sort_by(|a, b| a.metadata.name.cmp(&b.metadata.name));
    store.import(&manifests).await?;
    tracing::info!(count = manifests.len(), directory = %directory.display(), "imported local manifests");
    Ok(())
}
