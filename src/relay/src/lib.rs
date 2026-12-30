mod command;
mod dispatch;
mod local;
pub mod monitor;

pub use local::{authorize_remote, LocalCommand};
mod bridge;
mod server;
pub mod transport;
mod upstream;

pub const TCP_UPGRADE: &str = "mcpbroker-tcp/1";
pub const TCP_TARGET_HEADER: &str = "x-mcpbroker-tcp-endpoint";
const TCP_OPEN: &str = "relay/tcp/open";

pub use bridge::run as run_bridge_with_metrics;
pub use server::run as run_server_with_metrics;
pub use transport::direct::{ConnectProxy, ConnectTunnel};
pub use transport::{file_queue::FileQueueTransport, Delivery, RelayTransport};

pub async fn run_bridge(
    config: &mcpbroker_common::config::RelayConfig,
    secrets: &mcpbroker_common::config::Secrets,
) -> anyhow::Result<()> {
    run_bridge_with_metrics(config, secrets, Default::default()).await
}

pub async fn run_server(
    config: &mcpbroker_common::config::RelayConfig,
    secrets: &mcpbroker_common::config::Secrets,
    separator: mcpbroker_common::model::NamespaceSeparator,
) -> anyhow::Result<()> {
    run_server_with_metrics(config, secrets, separator, Default::default()).await
}
