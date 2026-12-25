mod console;

use std::{path::PathBuf, sync::Arc};

use anyhow::{ensure, Context, Result};
use clap::{ArgGroup, Parser, Subcommand};
use mcpbroker_common::{
    apm::{logging, metrics},
    config::Config,
};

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
    Broker,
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
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(path) = &cli.env_file {
        dotenvy::from_path(path)
            .with_context(|| format!("load environment file {}", path.display()))?;
    }
    let config = match &cli.command {
        Command::Api | Command::Controller | Command::Console { .. } => {
            Config::load_control_plane(&cli.config)?
        }
        Command::Relay { .. } => Config::load_relay(&cli.config)?,
        Command::Broker => Config::load(&cli.config)?,
    };
    let workers = match &cli.command {
        Command::Broker => config.server.broker.worker_threads,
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
                Command::Broker => "mcpbroker",
                Command::Controller => "mcpbroker-controller",
                Command::Relay { bridge: true, .. } => "mcpbroker-relay-bridge",
                Command::Relay { .. } => "mcpbroker-relay-server",
                Command::Console { .. } => "mcpbroker-console",
            };
            let _telemetry = logging::init(&config.logging, &config.mgmt.otel, service_name)?;
            let _management = if matches!(&cli.command, Command::Controller | Command::Relay { .. })
            {
                metrics::start(&config.mgmt, Arc::new(metrics::Metrics::default()), None).await?
            } else {
                None
            };
            match cli.command {
                Command::Api => mcpbroker_api::run(config).await,
                Command::Controller => mcpbroker_controller::run(&config.broker.controller).await,
                Command::Broker => mcpbroker_runtime::run(config).await,
                Command::Relay { bridge: true, .. } => {
                    mcpbroker_relay::run_bridge(&config.relayer).await
                }
                Command::Relay { .. } => mcpbroker_relay::run_server(&config.relayer).await,
                Command::Console { url } => console::run(&config, url).await,
            }
        })
}
