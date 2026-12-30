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
    #[command(group(ArgGroup::new("source").args(["manifest", "name"])))]
    Broker {
        /// Run this VirtualMCPServer manifest using its metadata.name.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Load the named VirtualMCPServer from the configured catalog.
        #[arg(long)]
        name: Option<String>,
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
            }),
        ..
    } = &cli.command
    {
        let config = if cli.config == Path::new("etc/mcpbroker.yaml") && !cli.config.exists() {
            Config::default()
        } else {
            Config::load_relay(&cli.config)?
        };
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
    let config = match &cli.command {
        Command::Relay { .. } => Config::load_relay(&cli.config)?,
        _ => Config::load(&cli.config)?,
    };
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
                    mcpbroker_controller::run(&config.broker.controller, &config.secrets).await
                }
                Command::Broker { manifest, name } => {
                    let source = match (manifest, name) {
                        (Some(path), _) => BrokerSource::Manifest(path),
                        (_, Some(name)) => BrokerSource::Catalog(name),
                        (None, None) => BrokerSource::Configured,
                    };
                    mcpbroker_runtime::run(config, source).await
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
