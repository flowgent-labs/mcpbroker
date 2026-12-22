use std::{path::Path, sync::Arc, time::Duration};

use aes_gcm::{
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload},
    Aes256Gcm, Nonce,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use mcp_broker_common::config::FileQueueConfig;
use sha2::{Digest, Sha256};

use super::encryption::{self, MailboxEncryption};

const PREFIX: &str = "mcp-relay-aes-gcm-v1:";

pub(super) struct Codec {
    direction: &'static str,
    keys: Option<Arc<Keys>>,
    mailbox: bool,
}

impl Codec {
    pub(super) fn new(direction: &'static str, keys: Option<Arc<Keys>>, mailbox: bool) -> Self {
        Self {
            direction,
            keys,
            mailbox,
        }
    }

    pub(super) fn encode(&self, data: Vec<u8>) -> Result<Vec<u8>> {
        let Some(keys) = &self.keys else {
            return Ok(data);
        };
        if self.mailbox {
            return keys.mailbox.encode(self.direction.as_bytes(), data);
        }
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let payload = Payload {
            msg: &data,
            aad: self.direction.as_bytes(),
        };
        let ciphertext = keys
            .legacy
            .encrypt(&nonce, payload)
            .map_err(|_| anyhow::anyhow!("encrypt queue record"))?;
        let mut record = nonce.to_vec();
        record.extend(ciphertext);
        Ok(serde_json::to_vec(&format!(
            "{PREFIX}{}",
            STANDARD_NO_PAD.encode(record)
        ))?)
    }

    pub(super) fn decode(&self, data: &[u8]) -> Result<Vec<u8>> {
        let data = data.trim_ascii();
        if let Some(record) = data.strip_prefix(format!("\"{}", encryption::PREFIX).as_bytes()) {
            let keys = self
                .keys
                .as_ref()
                .context("encrypted queue record requires a queue key")?;
            return keys.mailbox.decode(
                self.direction.as_bytes(),
                record
                    .strip_suffix(b"\"")
                    .context("invalid encrypted queue record")?,
            );
        }
        let prefix = format!("\"{PREFIX}");
        if let Some(record) = data.strip_prefix(prefix.as_bytes()) {
            let cipher = &self
                .keys
                .as_ref()
                .context("encrypted queue record requires a queue key")?
                .legacy;
            let payload = STANDARD_NO_PAD.decode(
                record
                    .strip_suffix(b"\"")
                    .context("invalid encrypted queue record")?,
            )?;
            ensure!(payload.len() >= 28, "invalid encrypted queue record");
            return cipher
                .decrypt(
                    Nonce::from_slice(&payload[..12]),
                    Payload {
                        msg: &payload[12..],
                        aad: self.direction.as_bytes(),
                    },
                )
                .map_err(|_| anyhow::anyhow!("queue authentication failed"));
        }
        ensure!(self.keys.is_none(), "expected an encrypted queue record");
        Ok(data.to_vec())
    }
}

pub(super) struct Keys {
    legacy: Aes256Gcm,
    mailbox: MailboxEncryption,
}

pub(super) async fn open_keys(
    config: &FileQueueConfig,
    project: &Path,
    mailbox_key: Option<String>,
) -> Result<Option<Arc<Keys>>> {
    let key = match mailbox_key {
        Some(key) => key,
        None => legacy_key(config, project).await?,
    };
    if key.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        tokio::task::spawn_blocking(move || {
            Arc::new(Keys {
                legacy: Aes256Gcm::new_from_slice(&Sha256::digest(&key))
                    .expect("SHA-256 digest length"),
                mailbox: MailboxEncryption::new(&key),
            })
        })
        .await?,
    ))
}

async fn legacy_key(config: &FileQueueConfig, project: &Path) -> Result<String> {
    if let Ok(key) = std::env::var("MCP_RELAY_QUEUE_KEY") {
        if !key.is_empty() {
            return Ok(key);
        }
    }
    if !config.encrypt_key.is_empty() {
        return Ok(config.encrypt_key.clone());
    }
    if !project.join(".git").exists() {
        return Ok(String::new());
    }
    let output = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new("git")
            .env_clear()
            .envs(std::env::vars_os().filter(|(name, _)| {
                !name
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("GIT_")
            }))
            .args(["config", "--local", "--get", "remote.origin.url"])
            .current_dir(project)
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    if output.status.success() {
        return Ok(String::from_utf8(output.stdout)?
            .trim_end_matches(['\r', '\n'])
            .into());
    }
    if output.status.code() == Some(1) && output.stderr.is_empty() {
        return Ok(String::new());
    }
    bail!("read the project Git origin or configure an explicit relay queue key")
}
