pub(crate) mod direct;
pub mod file_queue;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{bail, Result};
use async_trait::async_trait;

use mcpbroker_common::{
    config::{RelayConfig, Secrets, TransportKind},
    model::rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
};

use file_queue::FileQueueProvider;

pub struct Delivery {
    pub request: Result<JsonRpcRequest, RpcError>,
    pub receipt: u64,
}

#[async_trait]
pub trait RelayTransport: Send + Sync {
    #[doc(hidden)]
    fn streams(&self) -> Option<&file_queue::StreamMailbox> {
        None
    }

    async fn send(&self, request: JsonRpcRequest) -> Result<Option<JsonRpcResponse>>;
    async fn poll(&self) -> Result<Vec<Delivery>>;
    async fn complete(&self, delivery: &Delivery, response: Option<&JsonRpcResponse>)
        -> Result<()>;
    async fn sample(&self) -> Result<Option<mcpbroker_common::apm::metrics::QueueSample>> {
        Ok(None)
    }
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

pub fn provider<'a>(
    config: &'a RelayConfig,
    secrets: &Secrets,
) -> Result<Box<dyn TransportProvider + 'a>> {
    match config.transport.kind {
        TransportKind::File => Ok(Box::new(FileQueueProvider::new(
            &config.transport.file,
            &config.bridge,
            secrets
                .resolve_optional(&config.transport.file.secret_ref)?
                .unwrap_or_default(),
        ))),
        TransportKind::Connect => bail!("CONNECT transport uses the HTTP relay listener"),
    }
}
