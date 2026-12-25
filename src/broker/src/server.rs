use std::{path::Path, sync::Arc};

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::Authenticator,
    cache::Cache,
    config::{Config, ServerMode},
    model::{url, validate_name, Manifest},
    route::{server::serve_http, tls},
    storage::{import_manifests, VirtualServerStore},
    utils::fs::write_atomic,
};
use tokio::net::TcpListener;

use crate::{artifact::Artifacts, router, tfs::Tfs};

pub async fn run(config: Config) -> Result<()> {
    let mut broker = config.broker;
    let identity = &broker.virtual_mcp_server;
    validate_name(&identity.name).context("broker.virtual_mcp_server.name")?;
    let (manifest, database) = if identity.manifest.as_os_str().is_empty() {
        let store = VirtualServerStore::connect(&config.storage, &config.secret).await?;
        if broker.settings.mode == ServerMode::Local {
            import_manifests(&store, &broker.settings.manifests_dir).await?;
        }
        let manifest = store
            .get(&identity.name)
            .await?
            .with_context(|| format!("manifest {} is missing", identity.name))?
            .manifest()?;
        (manifest, Some(store))
    } else {
        (Manifest::read(&identity.manifest)?, None)
    };
    ensure!(
        identity.name == manifest.metadata.name,
        "configured broker name does not match manifest metadata.name"
    );
    manifest.validate()?;
    let mut server = config.server;
    if let Some(auth) = &manifest.spec.auth {
        broker.auth = auth.clone();
    }
    manifest
        .spec
        .performance
        .apply(&mut server.broker, &mut broker.settings);
    let transport = tls::acceptor(&server.tls, &config.secret)?;
    let cache = Cache::connect(&config.cache, &config.secret).await?;
    let auth = Authenticator::new(broker.auth.oidc.clone(), cache)?;
    let metrics = Arc::new(Metrics::default());
    let _management = metrics::start(&config.mgmt, metrics.clone(), database).await?;
    let listener = TcpListener::bind(server.broker.bind).await?;
    let listen = listener.local_addr()?;
    let scheme = if transport.is_some() { "https" } else { "http" };
    let resource = broker
        .settings
        .public_mcp_url
        .clone()
        .unwrap_or_else(|| format!("{scheme}://{listen}/mcp"));
    let public = url(&resource)?;
    let tfs = if let Some(settings) = &broker.tfs {
        Some(
            Tfs::new(
                settings,
                &config.secret,
                &identity.name,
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
        .map(|settings| {
            Artifacts::new(settings, &config.secret, &identity.name, public).map(Arc::new)
        })
        .transpose()?;
    let state = router::McpState::new(
        manifest,
        server.broker.clone(),
        &broker,
        artifacts.clone(),
        tfs.clone(),
        metrics.clone(),
    )?;
    let router = router::routes(state, auth, metrics, resource, artifacts, tfs);
    if let Some(path) = std::env::var_os("MCP_BROKER_READY_FILE") {
        write_atomic(Path::new(&path), listen.to_string().as_bytes())?;
    }
    tracing::info!(%listen, name = identity.name, "virtual MCP server listening");
    serve_http(
        listener,
        router,
        &server.broker,
        broker.settings.idle_timeout_seconds,
        transport,
    )
    .await
}
