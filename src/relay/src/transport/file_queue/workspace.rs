use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use mcpbroker_common::config::{BridgeConfig, FileQueueConfig};
use mcpbroker_common::model::{FilePsk, TunnelTlsMode, DEFAULT_FILE_TUNNEL_PATH};
use tokio::sync::OnceCell;

use crate::transport::{Transport, TransportProvider, Workspace};

use super::{key, log::active, FileQueueTransport, Side};

pub(in crate::transport) struct FileQueueProvider<'a> {
    config: &'a FileQueueConfig,
    bridge: &'a BridgeConfig,
    configured_key: String,
    mailbox: OnceCell<HostMailbox>,
}

struct HostMailbox {
    root: PathBuf,
    relative: PathBuf,
    vm: PathBuf,
    key: String,
}

impl<'a> FileQueueProvider<'a> {
    pub(in crate::transport) fn new(
        config: &'a FileQueueConfig,
        bridge: &'a BridgeConfig,
        configured_key: String,
    ) -> Self {
        Self {
            config,
            bridge,
            configured_key,
            mailbox: OnceCell::new(),
        }
    }

    async fn host_mailbox(&self, host: &Path) -> Result<&HostMailbox> {
        self.mailbox
            .get_or_try_init(|| async {
                let vm = self
                    .config
                    .mbox_vm_path
                    .clone()
                    .context("mailbox mode requires mbox_vm_path")?;
                let (_, relative) = vm_mailbox(&vm)?;
                prepare_default_mailbox(host).await?;
                let root = host_workspace(host, &relative)?;
                let mailbox = prepare_mailbox(&root, &relative)?;
                let key = if self.config.mode == TunnelTlsMode::None {
                    String::new()
                } else if !self.config.psk_secret_ref.is_empty() {
                    self.configured_key.clone()
                } else {
                    key::provision(&mailbox, &root, &self.configured_key)?
                };
                Ok(HostMailbox {
                    root,
                    relative,
                    vm,
                    key,
                })
            })
            .await
    }
}

#[async_trait]
impl TransportProvider for FileQueueProvider<'_> {
    fn psk_confirmation(&self) -> Result<Option<FilePsk>> {
        (self.config.mode == TunnelTlsMode::Psk && !self.config.psk_secret_ref.is_empty())
            .then(|| FilePsk::new(&self.configured_key))
            .transpose()
    }

    async fn proxy(&self) -> Result<Transport> {
        let interval = self
            .bridge
            .poll_interval
            .unwrap_or(self.config.poll_interval);
        ensure!(
            !interval.is_zero(),
            "relay proxy poll_interval must be positive"
        );
        let (project, queue, mailbox_key) = if let Some(vm) = &self.config.mbox_vm_path {
            prepare_default_mailbox(vm).await?;
            let (root, relative) = vm_mailbox(vm)?;
            let queue = prepare_mailbox(&root, &relative)?;
            let mailbox_key = if self.config.mode == TunnelTlsMode::None {
                String::new()
            } else if !self.config.psk_secret_ref.is_empty() {
                self.configured_key.clone()
            } else {
                key::wait(&queue, &self.configured_key, self.bridge.timeout, interval).await?
            };
            (root, queue, Some(mailbox_key))
        } else {
            let queue = absolute(Path::new(".cache"))?;
            let project = queue
                .parent()
                .context("queue must have a project directory")?
                .to_owned();
            (
                project,
                queue,
                (self.config.mode == TunnelTlsMode::None).then(String::new),
            )
        };
        Ok(Arc::new(
            FileQueueTransport::open_with_options(
                &self.configured_key,
                &project,
                &queue,
                Side::Proxy,
                (self.bridge.timeout, interval),
                mailbox_key,
            )
            .await?,
        ))
    }

    async fn servers(&self) -> Result<Vec<Workspace>> {
        if let Some(host) = &self.config.mbox_host_path {
            let mailbox = self.host_mailbox(host).await?;
            return discover_mapped(&mailbox.root, &mailbox.relative, &mailbox.vm, true).await;
        }
        ensure!(
            self.config.mbox_vm_path.is_none(),
            "server mailbox mode requires mbox_host_path"
        );
        discover(Path::new("."), Path::new(".cache")).await
    }

    async fn open(&self, workspace: &Workspace) -> Result<Transport> {
        let queue = workspace
            .host_artifacts
            .parent()
            .context("workspace queue is missing")?;
        let mailbox_key = if let Some(host) = &self.config.mbox_host_path {
            Some(self.host_mailbox(host).await?.key.clone())
        } else {
            (self.config.mode == TunnelTlsMode::None).then(String::new)
        };
        Ok(Arc::new(
            FileQueueTransport::open_with_options(
                &self.configured_key,
                &workspace.project,
                queue,
                Side::Server,
                (self.bridge.timeout, self.config.poll_interval),
                mailbox_key,
            )
            .await?,
        ))
    }

    fn interval(&self) -> Duration {
        self.config.poll_interval.max(Duration::from_millis(10))
    }
}

fn workspace(project: PathBuf, queue: PathBuf, vm_queue: &Path) -> Workspace {
    Workspace {
        project,
        host_artifacts: queue.join("artifacts"),
        vm_artifacts: vm_queue.join("artifacts"),
    }
}

async fn discover(root: &Path, vm_queue: &Path) -> Result<Vec<Workspace>> {
    let root = tokio::fs::canonicalize(root)
        .await
        .with_context(|| format!("open relay inbox root {}", root.display()))?;
    let relative = if vm_queue.is_absolute() {
        vm_queue
            .file_name()
            .map(Path::new)
            .context("VM queue needs a directory name")?
    } else {
        vm_queue
    };
    let rel: PathBuf = relative
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    anyhow::ensure!(
        relative.components().all(|part| matches!(
            part,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )) && !rel.as_os_str().is_empty(),
        "invalid VM queue path"
    );
    let vm_queue = if vm_queue.is_absolute() {
        vm_queue.to_owned()
    } else {
        Path::new("/workspace").join(&rel)
    };
    discover_mapped(&root, &rel, &vm_queue, false).await
}

const VM_ROOT: &str = "/workspace";

async fn prepare_default_mailbox(path: &Path) -> Result<()> {
    if path == Path::new(DEFAULT_FILE_TUNNEL_PATH) {
        tokio::fs::create_dir_all("/var/run/mcpbroker/relay").await?;
    }
    Ok(())
}

fn vm_mailbox(vm: &Path) -> Result<(PathBuf, PathBuf)> {
    let value = vm
        .to_str()
        .context("VM mailbox path must be UTF-8")?
        .trim_end_matches('/');
    let (root, relative) = [VM_ROOT, "/var/run/mcpbroker/relay"]
        .into_iter()
        .find_map(|root| {
            value
                .strip_prefix(root)?
                .strip_prefix('/')
                .map(|relative| (root, relative))
        })
        .context("VM mailbox must be below /workspace or /var/run/mcpbroker/relay")?;
    ensure!(
        !relative.contains(['\\', ':'])
            && relative
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")),
        "invalid VM mailbox path"
    );
    Ok((PathBuf::from(root), relative.split('/').collect()))
}

fn host_workspace(host: &Path, relative: &Path) -> Result<PathBuf> {
    ensure!(host.is_absolute(), "host mailbox path must be absolute");
    let root = relative
        .components()
        .try_fold(host, |path, _| path.parent())
        .context("host mailbox path has no workspace")?;
    ensure!(
        root.join(relative) == host,
        "host and VM mailbox suffixes must match"
    );
    Ok(root.canonicalize()?)
}

fn prepare_mailbox(project: &Path, relative: &Path) -> Result<PathBuf> {
    let mut queue = project.to_owned();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            anyhow::bail!("invalid mailbox component")
        };
        queue.push(part);
        match std::fs::create_dir(&queue) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(
            regular_directory(&queue),
            "mailbox path must be a real directory"
        );
    }
    Ok(queue)
}

async fn discover_mapped(
    root: &Path,
    relative: &Path,
    vm: &Path,
    mailbox: bool,
) -> Result<Vec<Workspace>> {
    let mut workspaces = Vec::new();
    let mut add = |project: PathBuf| {
        let queue = project.join(relative);
        let has_requests = if mailbox {
            queue
                .join("app.log")
                .symlink_metadata()
                .is_ok_and(|entry| entry.is_file())
        } else {
            active(&queue)
        };
        if has_requests
            && regular_directory(&queue)
            && queue
                .parent()
                .and_then(|p| p.canonicalize().ok())
                .is_some_and(|p| p.starts_with(&project))
        {
            workspaces.push(workspace(project, queue, vm));
        }
    };
    add(root.to_owned());
    let mut dirs = tokio::fs::read_dir(root).await?;
    while let Some(entry) = dirs.next_entry().await? {
        if entry.file_type().await?.is_dir() {
            add(entry.path());
        }
    }
    Ok(workspaces)
}

fn regular_directory(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

pub(crate) fn connect_workspace() -> Result<Workspace> {
    let project = std::env::current_dir()?;
    let queue = project.join(".cache");
    Ok(workspace(project, queue.clone(), &queue))
}
