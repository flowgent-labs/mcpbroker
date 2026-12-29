use std::{
    collections::VecDeque,
    io::{self, Write},
    path::Path,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use mcpbroker_common::config::{FileQueueConfig, Secrets};
use mcpbroker_common::model::TunnelTlsMode;
use serde_json::Value;

use super::{
    key,
    log::{Log, REQUEST, RESPONSE},
};

/// Read complete RPC records without acquiring a queue consumer lock or advancing its cursor.
pub async fn tail(
    path: &Path,
    count: usize,
    follow: bool,
    config: &FileQueueConfig,
    secrets: &Secrets,
) -> Result<()> {
    let name = match path.file_name().and_then(|name| name.to_str()) {
        Some(REQUEST) => REQUEST,
        Some(RESPONSE) => RESPONSE,
        _ => bail!("select an app.log or app.out relay queue"),
    };
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mailbox = parent
        .canonicalize()
        .context("resolve relay mailbox directory")?;
    let configured = super::super::file_key(config, secrets)?;
    let mut mailbox_key = if config.mode == TunnelTlsMode::None || !config.psk_secret_ref.is_empty()
    {
        Some(configured.clone())
    } else {
        key::configured_key(&configured)
    };
    if mailbox_key.is_none() {
        mailbox_key = key::existing(&mailbox)?;
    }
    if mailbox_key.is_none() {
        for root in [config.mbox_host_path.as_ref(), config.mbox_vm_path.as_ref()]
            .into_iter()
            .flatten()
        {
            if root.is_dir() {
                if let Some(key) = key::existing(root)? {
                    mailbox_key = Some(key);
                    break;
                }
            }
        }
    }
    let project = mailbox.parent().unwrap_or(&mailbox);
    let encryption = key::encryption(&configured, project, mailbox_key).await?;
    let log = Log::new(mailbox.join(name), name, encryption);
    let file = log
        .open()
        .await?
        .context("relay queue file does not exist")?;
    let mut identity = file.metadata().await?;
    let mut recent = VecDeque::with_capacity(count);
    let end = log
        .scan(file, 0, identity.len(), |offset| {
            if count != 0 {
                if recent.len() == count {
                    recent.pop_front();
                }
                recent.push_back(offset);
            }
        })
        .await?;
    let mut offset = recent.front().copied().unwrap_or(end);
    emit(&log, &mut offset, end).await?;
    if !follow {
        return Ok(());
    }

    let stop = tokio::signal::ctrl_c();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            result = &mut stop => return Ok(result?),
            _ = tokio::time::sleep(Duration::from_millis(150)) => {}
        }
        if let Some(file) = log.open().await? {
            let next = file.metadata().await?;
            if !same_file(&identity, &next) || next.len() < offset {
                offset = 0;
            }
            emit(&log, &mut offset, next.len()).await?;
            identity = next;
        }
    }
}

async fn emit(log: &Log, offset: &mut u64, end: u64) -> Result<()> {
    while *offset < end {
        let records = log.records(*offset, 32).await?;
        if records.is_empty() {
            break;
        }
        let mut output = io::stdout().lock();
        for (next, payload) in records {
            if next > end {
                return Ok(());
            }
            let value: Value = serde_json::from_slice(&payload)
                .context("relay RPC record is not JSON; check the mailbox key")?;
            serde_json::to_writer(&mut output, &value)?;
            writeln!(output)?;
            *offset = next;
        }
        output.flush()?;
    }
    Ok(())
}

fn same_file(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (left.dev(), left.ino()) == (right.dev(), right.ino())
    }
    #[cfg(not(unix))]
    {
        left.created().ok() == right.created().ok()
    }
}
