pub(crate) mod direct;
pub mod file_queue;
mod frame;
mod record;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{bail, Result};
use async_trait::async_trait;

use mcpbroker_common::{
    config::{RelayConfig, Secrets, TransportKind},
    model::{
        rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
        FilePsk, TunnelTlsMode,
    },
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
    fn psk_confirmation(&self) -> Result<Option<FilePsk>>;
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
            file_key(&config.transport.file, secrets)?,
        ))),
        TransportKind::Connect => bail!("CONNECT transport uses the HTTP relay listener"),
    }
}

pub(super) fn file_key(
    config: &mcpbroker_common::config::FileQueueConfig,
    secrets: &Secrets,
) -> Result<String> {
    if config.mode == TunnelTlsMode::None {
        return Ok(String::new());
    }
    if !config.psk_secret_ref.is_empty() {
        let key = secrets.resolve(&config.psk_secret_ref).or_else(|_| {
            for label in config.psk_secret_ref.split('.') {
                mcpbroker_common::model::validate_name(label)?;
            }
            std::fs::read_to_string(
                std::path::Path::new("/var/run/secrets/mcpbroker")
                    .join(&config.psk_secret_ref)
                    .join("key"),
            )
            .map_err(anyhow::Error::from)
        })?;
        let key = key.trim_end_matches(['\r', '\n']);
        anyhow::ensure!(!key.is_empty(), "FILE tunnel PSK is empty");
        return Ok(key.to_owned());
    }
    Ok(secrets
        .resolve_optional(&config.secret_ref)?
        .unwrap_or_default())
}
