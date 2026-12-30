use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::Authenticator,
    cache::Cache,
    config::Config,
    model::{url, validate_name, Manifest},
    route::{server::serve_http, tls},
    storage::{import_manifest, import_manifests, read_manifests, VirtualServerStore},
    utils::fs::write_atomic,
};
use tokio::net::TcpListener;

use crate::{artifact::Artifacts, router, tfs::Tfs};

pub enum BrokerSource {
    Manifest(PathBuf),
    Catalog(String),
    Configured,
}

pub async fn run(config: Config, source: BrokerSource) -> Result<()> {
    let (config, manifest, database) = match source {
        BrokerSource::Manifest(path) => {
            let mut manifests = read_manifests(&path).await?;
            ensure!(
                manifests.len() == 1,
                "expected one VirtualMCPServer document in {}",
                path.display()
            );
            let manifest = manifests.remove(0);
            let config = workload_config(config, &manifest)?;
            if manifest.spec.needs_native_tools() {
                let store = VirtualServerStore::connect(&config.storage, &config.secrets).await?;
                let manifest = import_manifest(
                    &store,
                    manifest,
                    &path,
                    config.broker.protocol.namespace_separator,
                )
                .await?;
                (config, manifest, Some(store))
            } else {
                (config, manifest, None)
            }
        }
        source => {
            let store = VirtualServerStore::connect(&config.storage, &config.secrets).await?;
            if config.broker.import_manifests_on_start {
                import_manifests(
                    &store,
                    &config.broker.manifests_dir,
                    config.broker.protocol.namespace_separator,
                )
                .await?;
            }
            let name = if let BrokerSource::Catalog(name) = source {
                validate_name(&name).context("invalid broker catalog name")?;
                name
            } else {
                let mut entries = store.list().await?;
                ensure!(entries.len() == 1, "broker requires --name when the catalog does not contain exactly one VirtualMCPServer");
                entries.remove(0).name
            };
            let manifest = store
                .get(&name)
                .await?
                .with_context(|| format!("manifest {name} is missing"))?
                .manifest()?;
            ensure!(
                name == manifest.metadata.name,
                "catalog name does not match manifest metadata.name"
            );
            (workload_config(config, &manifest)?, manifest, Some(store))
        }
    };
    let mut broker = config.broker;
    let separator = broker.protocol.namespace_separator;
    manifest.validate_resolved()?;
    manifest.validate_routing(separator)?;
    let name = manifest.metadata.name.clone();
    let mut server = config.server;
    if let Some(auth) = &manifest.spec.auth {
        broker.auth = auth.clone();
    }
    manifest.spec.performance.apply(&mut server.broker);
    let transport = tls::acceptor(&server.tls, &config.secrets)?;
    let cache = Cache::connect(&config.cache, &config.secrets).await?;
    let auth = Authenticator::new(broker.auth.oidc.clone(), cache)?;
    let metrics = Arc::new(Metrics::default());
    let _management = metrics::start(&config.mgmt, metrics.clone(), database).await?;
    let listener = TcpListener::bind(server.broker.bind).await?;
    let listen = listener.local_addr()?;
    let scheme = if transport.is_some() { "https" } else { "http" };
    let resource = broker
        .public_mcp_url
        .clone()
        .unwrap_or_else(|| format!("{scheme}://{listen}/mcp"));
    let public = url(&resource)?;
    let tfs = if let Some(settings) = &broker.tfs {
        Some(
            Tfs::new(
                settings,
                &config.secrets,
                &name,
                public.clone(),
                broker.allowed_origins.clone(),
            )
            .await?,
        )
    } else {
        None
    };
    let artifacts = broker
        .artifacts
        .as_ref()
        .map(|settings| Artifacts::new(settings, &config.secrets, &name, public).map(Arc::new))
        .transpose()?;
    let state = router::McpState::new(
        manifest,
        server.broker.clone(),
        &broker,
        &config.secrets,
        separator,
        artifacts.clone(),
        tfs.clone(),
        metrics.clone(),
        config.logging.mcp_debug_max_bytes,
    )?;
    let router = router::routes(state, auth, metrics, resource, artifacts, tfs);
    if let Some(path) = std::env::var_os("MCP_BROKER_READY_FILE") {
        write_atomic(Path::new(&path), listen.to_string().as_bytes())?;
    }
    tracing::info!(%listen, %name, "virtual MCP server listening");
    serve_http(listener, router, &server.broker, transport).await
}

fn workload_config(config: Config, manifest: &Manifest) -> Result<Config> {
    if let Some(secret) = &manifest.spec.secret_ref {
        let path = config.broker.secret_path(secret)?;
        return config.load_secret_file(&path);
    }
    Ok(config)
}
