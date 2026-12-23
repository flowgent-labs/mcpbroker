use std::path::{Path, PathBuf};

use anyhow::{ensure, Result};
use mcp_broker_common::utils::json::string;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

const INLINE: usize = 1024 * 1024;

pub(super) struct Artifacts {
    host: PathBuf,
    vm: PathBuf,
}

impl Artifacts {
    pub(super) fn new(host: PathBuf, vm: PathBuf) -> Self {
        Self { host, vm }
    }

    pub(super) async fn create(&self, filename: &str) -> Result<Artifact> {
        tokio::fs::create_dir_all(&self.host).await?;
        ensure!(
            !self.host.symlink_metadata()?.file_type().is_symlink(),
            "artifact directory cannot be a symlink"
        );
        let temp = tempfile::Builder::new()
            .prefix(".relay-output-")
            .tempfile_in(&self.host)?;
        let file = tokio::fs::File::from_std(temp.reopen()?);
        Ok(Artifact {
            file,
            temp,
            host: self.host.join(filename),
            vm: self.vm.join(filename),
        })
    }
}

pub(super) struct Artifact {
    pub(super) file: tokio::fs::File,
    temp: tempfile::NamedTempFile,
    host: PathBuf,
    vm: PathBuf,
}

impl Artifact {
    pub(super) async fn publish(self, output: &Capture, stdout_only: bool) -> Result<Value> {
        self.file.sync_all().await?;
        let (first, last) = timestamps(self.temp.path(), output.truncated).await?;
        drop(self.file);
        self.temp.persist_noclobber(&self.host)?;
        let vm_path = self.vm.to_string_lossy().replace('\\', "/");
        let line_count = output.lines
            + u64::from(!output.truncated && output.last.is_some_and(|byte| byte != b'\n'));
        let cursor = output.truncated.then_some(output.size);
        let mut metadata = json!({
            "host_path":self.host, "vm_path":vm_path, "line_count":line_count,
            "size_bytes":output.size, "truncated":output.truncated, "next_cursor":cursor
        });
        if let Some(first) = first {
            metadata["first_timestamp"] = first;
        }
        if let Some(last) = last {
            metadata["last_timestamp"] = last;
        }
        if stdout_only {
            metadata["stream"] = json!("stdout");
        }
        Ok(metadata)
    }
}

pub(super) fn filename(id: Option<&Value>, ext: &str) -> String {
    let base = id.map(string).unwrap_or_else(|| "notification".into());
    let base: String = base
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
    format!("{base}_{stamp}_{}.{ext}", Uuid::new_v4().simple())
}

pub(super) fn extension(path: &str) -> Option<&str> {
    if path.is_empty() {
        return Some("log");
    }
    if path.starts_with(['/', '\\'])
        || path.contains(':')
        || path
            .split(['/', '\\'])
            .any(|part| part.is_empty() || part.ends_with(['.', ' ']))
    {
        return None;
    }
    let ext = Path::new(path.rsplit(['/', '\\']).next()?)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("log");
    (!ext.is_empty() && ext.len() < 16 && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then_some(ext)
}

#[derive(Default)]
pub(super) struct Capture {
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
    size: usize,
    lines: u64,
    last: Option<u8>,
    pub(super) truncated: bool,
    pub(super) inline_truncated: bool,
}

impl Capture {
    pub(super) async fn drain(
        &mut self,
        stdout: &mut (impl AsyncRead + Unpin),
        stderr: &mut (impl AsyncRead + Unpin),
        artifact: &mut tokio::fs::File,
        (limit, stdout_only): (usize, bool),
    ) -> std::io::Result<()> {
        let mut buffers = ([0; 8192], [0; 8192]);
        let (mut out_open, mut err_open) = (true, true);
        while out_open || err_open {
            let (data, destination, store) = tokio::select! {
                result = stdout.read(&mut buffers.0), if out_open => {
                    let size = result?;
                    out_open = size != 0;
                    (&buffers.0[..size], &mut self.stdout, true)
                }
                result = stderr.read(&mut buffers.1), if err_open => {
                    let size = result?;
                    err_open = size != 0;
                    (&buffers.1[..size], &mut self.stderr, !stdout_only)
                }
            };
            let kept = data.len().min(INLINE.saturating_sub(destination.len()));
            destination.extend_from_slice(&data[..kept]);
            self.inline_truncated |= kept < data.len();
            if !store {
                continue;
            }
            let stored = data.len().min(limit.saturating_sub(self.size));
            if stored > 0 {
                artifact.write_all(&data[..stored]).await?;
                self.size += stored;
                self.lines += data[..stored].iter().filter(|&&byte| byte == b'\n').count() as u64;
                self.last = Some(data[stored - 1]);
            }
            self.truncated |= stored < data.len();
        }
        Ok(())
    }
}

async fn timestamps(path: &Path, truncated: bool) -> Result<(Option<Value>, Option<Value>)> {
    let mut reader = BufReader::new(tokio::fs::File::open(path).await?);
    let mut line = Vec::new();
    let (mut first, mut last) = (None, None);
    while reader.read_until(b'\n', &mut line).await? != 0 {
        if truncated && !line.ends_with(b"\n") {
            break;
        }
        let text = line.trim_ascii();
        if !text.is_empty() {
            let Ok(value) = serde_json::from_slice::<Value>(text) else {
                return Ok((None, None));
            };
            if let Some(stamp) = ["timestamp", "ts", "time"]
                .iter()
                .filter_map(|key| value.get(key))
                .find(|stamp| stamp.is_number() || stamp.is_string())
            {
                first.get_or_insert_with(|| stamp.clone());
                last = Some(stamp.clone());
            }
        }
        line.clear();
    }
    Ok((first, last))
}
