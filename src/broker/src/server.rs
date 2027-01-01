use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{ensure, Result};
use mcpbroker_common::{
    apm::metrics::{self, Metrics},
    auth::oidc::Authenticator,
    cache::Cache,
    config::Config,
    model::{url, Manifest},
    route::{
        server::serve_http,
        tls,
        vms::{INVENTORY_PATH, INVENTORY_TOKEN_ENV, INVENTORY_TOKEN_HEADER},
    },
    storage::read_manifests,
    utils::fs::write_atomic,
};
use tokio::net::TcpListener;

use crate::{artifact::Artifacts, router, tfs::Tfs};

pub enum BrokerSource {
    Manifest(PathBuf),
}

pub async fn run(config: Config, source: BrokerSource) -> Result<()> {
    let BrokerSource::Manifest(path) = source;
    let mut manifests = read_manifests(&path).await?;
    ensure!(
        manifests.len() == 1,
        "expected one VirtualMCPServer document in {}",
        path.display()
    );
    let mut manifest = manifests.remove(0);
    let config = workload_config(config, &manifest)?;
    let directory = config.broker.manifests_dir.clone();
    manifest = tokio::task::spawn_blocking(move || {
        mcpbroker_common::openapi::resolve_manifest(
            &mut manifest,
            &mcpbroker_common::openapi::SchemaRoot(&directory),
        )?;
        Ok::<_, anyhow::Error>(manifest)
    })
    .await??;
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
    let _management = metrics::start(&config.mgmt, metrics.clone(), None).await?;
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
    let inventory = std::env::var(INVENTORY_TOKEN_ENV)
        .ok()
        .filter(|token| !token.is_empty())
        .map(|token| Arc::new((token, manifest.spec.native_tools.clone())));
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
    let public_name = name.clone();
    let router = router::routes(state, auth, metrics, resource, artifacts, tfs);
    let router = if let Some(inventory) = inventory {
        router.route(
            INVENTORY_PATH,
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let inventory = inventory.clone();
                async move {
                    use axum::response::IntoResponse;
                    #[allow(deprecated)]
                    let approved = headers.get(INVENTORY_TOKEN_HEADER).is_some_and(|header| {
                        ring::constant_time::verify_slices_are_equal(
                            header.as_bytes(),
                            inventory.0.as_bytes(),
                        )
                        .is_ok()
                    });
                    if approved {
                        axum::Json(&inventory.1).into_response()
                    } else {
                        axum::http::StatusCode::NOT_FOUND.into_response()
                    }
                }
            }),
        )
    } else {
        router
    };
    let router = axum::Router::new()
        .fallback_service(router)
        .layer(axum::middleware::from_fn(
            move |mut request: axum::extract::Request, next: axum::middleware::Next| {
                let name = public_name.clone();
                async move {
                    let uri = request.uri();
                    if let Some((_, target)) =
                        mcpbroker_common::route::vms::workload_path(uri.path())
                            .filter(|(candidate, _)| *candidate == name)
                    {
                        let target = uri
                            .query()
                            .map_or(target.clone(), |query| format!("{target}?{query}"));
                        if let Ok(uri) = target.parse() {
                            *request.uri_mut() = uri;
                        }
                    }
                    next.run(request).await
                }
            },
        ));
    if let Some(path) = std::env::var_os("MCP_BROKER_READY_FILE") {
        write_atomic(Path::new(&path), listen.to_string().as_bytes())?;
    }
    tracing::info!(%listen, %name, "virtual MCP server listening");
    serve_http(listener, router, &server.broker, transport).await
}

fn workload_config(config: Config, manifest: &Manifest) -> Result<Config> {
    if let Some(secret) = &manifest.spec.secret_ref {
        return config.load_vms_secret(secret);
    }
    Ok(config)
}
