use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use mcpbroker_common::{
    config::{FileQueueConfig, Secrets},
    model::{
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse},
        TunnelTlsMode,
    },
};
use tokio::{sync::oneshot, task::JoinHandle};

use crate::transport::{Delivery, QueueError, RelayTransport};

use super::{log::Files, Side};

type Waiters = Mutex<HashMap<String, Waiter>>;

struct Waiter {
    ticket: uuid::Uuid,
    response: Option<oneshot::Sender<JsonRpcResponse>>,
}

pub struct FileQueueTransport {
    files: Arc<Files>,
    waiters: Arc<Waiters>,
    timeout: Duration,
    side: Side,
    pump: Option<JoinHandle<()>>,
    _reader_lock: std::fs::File,
}

impl FileQueueTransport {
    pub async fn open(
        config: &FileQueueConfig,
        secrets: &Secrets,
        project: &Path,
        dir: &Path,
        side: Side,
        timeout: Duration,
    ) -> Result<Self> {
        let key = super::super::file_key(config, secrets)?;
        let mailbox_key = (config.mode == TunnelTlsMode::None || !config.psk_secret_ref.is_empty())
            .then(|| key.clone());
        Self::open_with_options(
            &key,
            project,
            dir,
            side,
            (timeout, config.poll_interval),
            mailbox_key,
        )
        .await
    }

    pub(super) async fn open_with_options(
        configured_key: &str,
        project: &Path,
        dir: &Path,
        side: Side,
        settings: (Duration, Duration),
        mailbox_key: Option<String>,
    ) -> Result<Self> {
        let (timeout, interval) = settings;
        ensure!(!interval.is_zero(), "relay poll_interval must be positive");
        let (files, reader_lock) =
            Files::open(configured_key, project, dir, side, mailbox_key).await?;
        let files = Arc::new(files);
        let waiters = Arc::new(Waiters::default());
        let pump = (side == Side::Proxy)
            .then(|| tokio::spawn(response_loop(files.clone(), waiters.clone(), interval)));
        Ok(Self {
            files,
            waiters,
            timeout,
            side,
            pump,
            _reader_lock: reader_lock,
        })
    }
}

impl Drop for FileQueueTransport {
    fn drop(&mut self) {
        if let Some(pump) = &self.pump {
            pump.abort();
        }
    }
}

struct Waiting<'a> {
    waiters: &'a Waiters,
    key: String,
    ticket: uuid::Uuid,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Some(waiter) = self
            .waiters
            .lock()
            .expect("waiter mutex")
            .get_mut(&self.key)
        {
            if waiter.ticket == self.ticket {
                waiter.response = None;
            }
        }
    }
}

#[async_trait]
impl RelayTransport for FileQueueTransport {
    fn streams(&self) -> Option<&super::StreamMailbox> {
        self.files.streams.as_ref()
    }

    async fn sample(&self) -> Result<Option<mcpbroker_common::apm::metrics::QueueSample>> {
        let offset = self.files.state.lock().await.offset;
        Ok(Some(self.files.input.sample(offset).await?))
    }

    async fn send(&self, request: JsonRpcRequest) -> Result<Option<JsonRpcResponse>> {
        ensure!(self.side == Side::Proxy, "only the proxy can send requests");
        let Some(id) = request.id.as_ref() else {
            self.files.append(&request).await?;
            return Ok(None);
        };
        let key = id_key(id).context("invalid JSON-RPC ID")?;
        let (tx, rx) = oneshot::channel();
        let ticket = uuid::Uuid::new_v4();
        {
            let mut waiters = self.waiters.lock().expect("waiter mutex");
            ensure!(waiters.len() < 16_384, "relay waiter capacity reached");
            if waiters.contains_key(&key) {
                return Err(QueueError::DuplicateId.into());
            }
            waiters.insert(
                key.clone(),
                Waiter {
                    ticket,
                    response: Some(tx),
                },
            );
        }
        let _waiting = Waiting {
            waiters: &self.waiters,
            key,
            ticket,
        };
        self.files.append(&request).await?;
        let response = tokio::time::timeout(self.timeout, rx)
            .await
            .map_err(|_| QueueError::Timeout)??;
        Ok(Some(response))
    }

    async fn poll(&self) -> Result<Vec<Delivery>> {
        ensure!(
            self.side == Side::Server,
            "only the server can poll requests"
        );
        let cursor = self.files.state.lock().await;
        let records = self.files.input.records(cursor.offset, 32).await?;
        Ok(records
            .into_iter()
            .map(|(receipt, line)| Delivery {
                request: JsonRpcRequest::parse(&line),
                receipt,
            })
            .collect())
    }

    async fn complete(
        &self,
        delivery: &Delivery,
        response: Option<&JsonRpcResponse>,
    ) -> Result<()> {
        ensure!(
            self.side == Side::Server,
            "only the server can complete requests"
        );
        let mut cursor = self.files.state.lock().await;
        if delivery.receipt == cursor.offset {
            return Ok(());
        }
        ensure!(
            delivery.receipt > cursor.offset,
            "cannot move the queue offset backwards"
        );
        if cursor.published != Some(delivery.receipt) {
            if let Some(response) = response {
                self.files.append(response).await?;
            }
            cursor.published = Some(delivery.receipt);
        }
        cursor.commit(delivery.receipt)?;
        Ok(())
    }
}

async fn response_loop(files: Arc<Files>, waiters: Arc<Waiters>, interval: Duration) {
    loop {
        if let Err(error) = responses(&files, &waiters).await {
            tracing::warn!(%error, "read relay response queue");
        }
        tokio::time::sleep(interval).await;
    }
}

async fn responses(files: &Files, waiters: &Waiters) -> Result<()> {
    let mut cursor = files.state.lock().await;
    if let Some(offset) = cursor.published {
        cursor.commit(offset)?;
    }
    for (receipt, bytes) in files.input.records(cursor.offset, 64).await? {
        match serde_json::from_slice::<JsonRpcResponse>(&bytes) {
            Ok(response) if response.jsonrpc == "2.0" => {
                if let Some(key) = id_key(&response.id) {
                    if let Some(waiter) = waiters
                        .lock()
                        .expect("waiter mutex")
                        .remove(&key)
                        .and_then(|entry| entry.response)
                    {
                        let _ = waiter.send(response);
                    }
                }
            }
            _ => tracing::warn!(offset = cursor.offset, "discarding invalid relay response"),
        }
        cursor.published = Some(receipt);
        cursor.commit(receipt)?;
    }
    Ok(())
}
