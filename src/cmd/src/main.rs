mod console;

use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use clap::{ArgGroup, Parser, Subcommand};
use mcp_broker_common::{apm::logging, config::Config};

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
                Command::Api => "mcp-broker-api",
                Command::Broker => "mcp-broker",
                Command::Controller => "mcp-broker-controller",
                Command::Relay { bridge: true, .. } => "mcp-broker-relay-bridge",
                Command::Relay { .. } => "mcp-broker-relay-server",
                Command::Console { .. } => "mcp-broker-console",
            };
            let _telemetry = logging::init(&config.logging, &config.mgmt.otel, service_name)?;
            match cli.command {
                Command::Api => mcp_broker_api::run(config).await,
                Command::Controller => mcp_broker_controller::run(&config.broker.controller).await,
                Command::Broker => mcp_broker_runtime::run(config).await,
                Command::Relay { bridge: true, .. } => {
                    mcp_broker_relay::run_bridge(&config.relayer).await
                }
                Command::Relay { .. } => mcp_broker_relay::run_server(&config.relayer).await,
                Command::Console { url } => console::run(&config, url).await,
            }
        })
}
