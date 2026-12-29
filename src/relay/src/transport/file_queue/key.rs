use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use aes_gcm::aead::{rand_core::RngCore, OsRng};
use anyhow::{bail, ensure, Context, Result};

use super::encryption::MailboxEncryption;

const KEY_NAME: &str = "relay.queue-key";
const KEY_DIR: &str = ".git/objects/k";
const MAX_KEY_BYTES: u64 = 4096;

pub(super) fn configured_key(configured: &str) -> Option<String> {
    if configured.is_empty() {
        std::env::var("MCP_RELAY_QUEUE_KEY")
            .ok()
            .filter(|key| !key.is_empty())
    } else {
        Some(configured.to_owned())
    }
}

pub(super) async fn encryption(
    configured: &str,
    project: &Path,
    mailbox_key: Option<String>,
) -> Result<Option<Arc<MailboxEncryption>>> {
    let key = match mailbox_key {
        Some(key) => key,
        None => legacy_key(configured, project).await?,
    };
    if key.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        tokio::task::spawn_blocking(move || Arc::new(MailboxEncryption::new(&key))).await?,
    ))
}

async fn legacy_key(configured: &str, project: &Path) -> Result<String> {
    if let Some(key) = std::env::var("MCP_RELAY_QUEUE_KEY")
        .ok()
        .filter(|key| !key.is_empty())
    {
        return Ok(key);
    }
    if !configured.is_empty() {
        return Ok(configured.into());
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

pub(super) fn existing(mailbox: &Path) -> Result<Option<String>> {
    read_key(&key_dir(mailbox, false)?)
}

pub(super) fn provision(
    mailbox: &Path,
    previous_workspace: &Path,
    configured: &str,
) -> Result<String> {
    if let Some(key) = configured_key(configured) {
        return Ok(key);
    }
    let dir = key_dir(mailbox, true)?;
    if let Some(key) = read_key(&dir)? {
        return Ok(key);
    }
    let previous = if previous_workspace
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|entry| entry.is_dir())
    {
        read_key(&key_dir(previous_workspace, false)?)?
    } else {
        None
    };
    let key = previous.unwrap_or_else(|| {
        let mut data = [0; 32];
        OsRng.fill_bytes(&mut data);
        hex::encode(data)
    });
    let mut temporary = tempfile::Builder::new()
        .prefix(".relay.queue-key.")
        .tempfile_in(&dir)?;
    writeln!(temporary, "{key}")?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(dir.join(KEY_NAME)) {
        Ok(_) => Ok(key),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
            read_key(&dir)?.context("workspace key disappeared during publication")
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn wait(
    mailbox: &Path,
    configured: &str,
    timeout: Duration,
    interval: Duration,
) -> Result<String> {
    if let Some(key) = configured_key(configured) {
        return Ok(key);
    }
    tokio::time::timeout(timeout, async {
        loop {
            if let Some(key) = read_key(&key_dir(mailbox, false)?)? {
                return Ok(key);
            }
            tokio::time::sleep(interval).await;
        }
    })
    .await
    .context("waiting for the host to provision the mailbox key")?
}

fn key_dir(root: &Path, create: bool) -> Result<PathBuf> {
    ensure!(
        root.symlink_metadata()?.is_dir(),
        "mailbox must be a real directory"
    );
    let mut dir = root.to_owned();
    for component in KEY_DIR.split('/') {
        dir.push(component);
        if create {
            match fs::create_dir(&dir) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        match dir.symlink_metadata() {
            Ok(entry) => ensure!(
                entry.is_dir(),
                "workspace key directory must be a real directory"
            ),
            Err(error) if !create && error.kind() == ErrorKind::NotFound => {
                return Ok(root.join(KEY_DIR))
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(dir)
}

fn read_key(dir: &Path) -> Result<Option<String>> {
    let path = dir.join(KEY_NAME);
    match path.symlink_metadata() {
        Ok(entry) => ensure!(entry.is_file(), "relay.queue-key must be a regular file"),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let mut data = String::new();
    fs::File::open(&path)?
        .take(MAX_KEY_BYTES + 1)
        .read_to_string(&mut data)?;
    let key = data.trim_end_matches(['\r', '\n']);
    ensure!(
        data.len() as u64 <= MAX_KEY_BYTES && !key.is_empty() && !key.contains(['\r', '\n', '\0']),
        "relay.queue-key must contain one non-empty key line"
    );
    Ok(Some(key.into()))
}
