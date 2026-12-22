pub mod file_queue;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{bail, Result};
use async_trait::async_trait;

use mcp_broker_common::{
    config::RelayConfig,
    model::rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
};

use file_queue::FileQueueProvider;

pub struct Delivery {
    pub request: Result<JsonRpcRequest, RpcError>,
    pub receipt: u64,
}

#[async_trait]
pub trait RelayTransport: Send + Sync {
    async fn send(&self, request: JsonRpcRequest) -> Result<Option<JsonRpcResponse>>;
    async fn poll(&self) -> Result<Vec<Delivery>>;
    async fn complete(&self, delivery: &Delivery, response: Option<&JsonRpcResponse>)
        -> Result<()>;
}

pub type Transport = Arc<dyn RelayTransport>;

pub struct Workspace {
    pub project: PathBuf,
    pub host_artifacts: PathBuf,
    pub vm_artifacts: PathBuf,
}

#[async_trait]
pub trait TransportProvider: Send + Sync {
    async fn proxy(&self) -> Result<Transport>;
    async fn servers(&self) -> Result<Vec<Workspace>>;
    async fn open(&self, workspace: &Workspace) -> Result<Transport>;
    fn interval(&self) -> Duration;
}

#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error("request id already in use")]
    DuplicateId,
    #[error("relay timeout")]
    Timeout,
}

pub fn provider(config: &RelayConfig) -> Result<Box<dyn TransportProvider + '_>> {
    match config.transport.kind.as_str() {
        "file_queue" => Ok(Box::new(FileQueueProvider::new(
            &config.transport.file_queue,
            &config.proxy,
        ))),
        "http" | "mqtt" | "redis_stream" => bail!(
            "relay transport {} is reserved and has no registered implementation",
            config.transport.kind
        ),
        kind => bail!("unknown relay transport {kind}"),
    }
}
