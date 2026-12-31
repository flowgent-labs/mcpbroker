mod console;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{ensure, Context, Result};
use clap::{ArgGroup, Parser, Subcommand};
use mcpbroker_common::{
    apm::{logging, metrics},
    config::Config,
};
use mcpbroker_runtime::BrokerSource;

#[derive(Parser)]
#[command(version, about = "Enterprise-grade stateless MCP broker")]
struct Cli {
    #[arg(short, long, global = true, default_value = "etc/mcpbroker.yaml")]
    config: PathBuf,
    #[arg(short = 'E', long, global = true)]
    env_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the management API and web console.
    Api,
    /// Serve one virtual MCP server.
    Broker {
        /// A file containing exactly one VirtualMCPServer.
        #[arg(short = 'f', long = "manifest")]
        manifest: PathBuf,
    },
    /// Reconcile VirtualMCPServer custom resources through the management API.
    Controller,
    /// Bridge a sandbox and its host.
    #[command(group(ArgGroup::new("role").required(true).multiple(false).args(["bridge", "server"])))]
    Relay {
        #[arg(long, alias = "proxy")]
        bridge: bool,
        #[arg(long)]
        server: bool,
        #[arg(short = 'f', long)]
        manifest: PathBuf,
        #[arg(long)]
        backend: Option<String>,
        #[arg(long)]
        mailbox_path: Option<PathBuf>,
    },
    /// Connect to the management API from a terminal.
    Console {
        #[arg(long)]
        url: Option<String>,
        #[command(subcommand)]
        tool: Option<ConsoleTool>,
    },
}

#[derive(Subcommand)]
enum ConsoleTool {
    /// Decode and follow an encrypted FILE Relay queue as JSON.
    Relay {
        #[arg(long, default_value_t = 99, value_parser = clap::value_parser!(u16).range(0..=10000))]
        tail: u16,
        /// Print the requested records and exit.
        #[arg(long)]
        no_follow: bool,
        /// Path to app.log or app.out.
        file: PathBuf,
        #[arg(short = 'f', long)]
        manifest: Option<PathBuf>,
        #[arg(long)]
        backend: Option<String>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    // The optional Google Cloud SDK enables a second Rustls provider.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    if let Some(path) = &cli.env_file {
        dotenvy::from_path(path)
            .with_context(|| format!("load environment file {}", path.display()))?;
    }
    if let Command::Console {
        tool:
            Some(ConsoleTool::Relay {
                tail,
                no_follow,
                file,
                manifest,
                backend,
            }),
        ..
    } = &cli.command
    {
        let mut config = if cli.config == Path::new("etc/mcpbroker.yaml") && !cli.config.exists() {
            Config::default()
        } else {
            Config::load_relay(&cli.config)?
        };
        if let Some(path) = manifest {
            config = relay_config(config, path, backend.as_deref(), None)?;
        }
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(mcpbroker_relay::transport::file_queue::tail(
                file,
                usize::from(*tail),
                !no_follow,
                &config.relayer.transport.file,
                &config.secrets,
            ));
    }
    let mut config = match &cli.command {
        Command::Relay {
            manifest,
            backend,
            mailbox_path,
            ..
        } => relay_config(
            Config::load_relay(&cli.config)?,
            manifest,
            backend.as_deref(),
            mailbox_path.clone(),
        )?,
        _ => Config::load(&cli.config)?,
    };
    if matches!(cli.command, Command::Relay { server: true, .. }) {
        if let Some(tunnel) = &config.relayer.transport.connect.tunnel {
            use mcpbroker_common::model::TunnelTlsMode;
            if tunnel.tls.mode != TunnelTlsMode::None {
                let ca =
                    (tunnel.tls.mode == TunnelTlsMode::Mtls).then_some(tunnel.tls.ca_cert.as_str());
                let acceptor = mcpbroker_common::route::tls::acceptor_with_client_ca(
                    &config.server.tls,
                    &config.secrets,
                    ca,
                )?
                .context("CONNECT TLS server requires server.tls certificate and key")?;
                config.relayer.transport.connect.acceptor = Some(acceptor);
            }
        }
    }
    let workers = match &cli.command {
        Command::Broker { .. } => config.server.broker.worker_threads,
        _ => config.server.api.worker_threads,
    };
    ensure!(workers > 0, "HTTP worker_threads must be positive");
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()?
        .block_on(async {
            let service_name = match &cli.command {
                Command::Api => "mcpbroker-api",
                Command::Broker { .. } => "mcpbroker",
                Command::Controller => "mcpbroker-controller",
                Command::Relay { bridge: true, .. } => "mcpbroker-relay-bridge",
                Command::Relay { .. } => "mcpbroker-relay-server",
                Command::Console { .. } => "mcpbroker-console",
            };
            let _telemetry = logging::init(&config.logging, &config.mgmt.otel, service_name)?;
            let relay_metrics = Arc::new(metrics::Metrics::default());
            let _management = if matches!(&cli.command, Command::Controller | Command::Relay { .. })
            {
                metrics::start(&config.mgmt, relay_metrics.clone(), None).await?
            } else {
                None
            };
            match cli.command {
                Command::Api => mcpbroker_api::run(config).await,
                Command::Controller => {
                    mcpbroker_controller::run(
                        &config.controller,
                        &config.broker.deploy.kubernetes.kube_auth,
                        &config.secrets,
                    )
                    .await
                }
                Command::Broker { manifest } => {
                    mcpbroker_runtime::run(config, BrokerSource::Manifest(manifest)).await
                }
                Command::Relay { bridge: true, .. } => {
                    let _heartbeat = mcpbroker_relay::monitor::heartbeat(
                        &config.relayer,
                        &config.secrets,
                        "bridge",
                    )?;
                    mcpbroker_relay::run_bridge_with_metrics(
                        &config.relayer,
                        &config.secrets,
                        relay_metrics,
                    )
                    .await
                }
                Command::Relay { .. } => {
                    let _heartbeat = mcpbroker_relay::monitor::heartbeat(
                        &config.relayer,
                        &config.secrets,
                        "server",
                    )?;
                    mcpbroker_relay::run_server_with_metrics(
                        &config.relayer,
                        &config.secrets,
                        config.broker.protocol.namespace_separator,
                        relay_metrics,
                    )
                    .await
                }
                Command::Console { url, .. } => console::run(&config, url).await,
            }
        })
}

fn relay_config(
    mut config: Config,
    path: &Path,
    backend: Option<&str>,
    mailbox: Option<PathBuf>,
) -> Result<Config> {
    use mcpbroker_common::model::{BackendKind, Manifest};
    let manifest = Manifest::parse(&std::fs::read_to_string(path)?)?;
    if let Some(reference) = manifest.spec.secret_ref.as_deref() {
        config = config.load_vms_secret(reference)?;
    }
    let mut choices = manifest.spec.backends.iter().filter(|candidate| {
        candidate.kind == BackendKind::Relay && backend.is_none_or(|name| name == candidate.name)
    });
    let selected = choices
        .next()
        .context("manifest has no matching relay backend")?;
    ensure!(
        choices.next().is_none(),
        "select the relay backend with --backend"
    );
    config
        .relayer
        .configure_tunnel(selected.relay_tunnel()?, mailbox)?;
    Ok(config)
}
