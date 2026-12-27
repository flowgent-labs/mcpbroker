use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, SeekFrom},
    path::{Path, PathBuf},
};

use anyhow::{bail, ensure, Context, Result};
use fs2::FileExt;
use mcpbroker_common::utils::fs::write_atomic;
use tokio::{
    io::{AsyncBufReadExt, AsyncSeekExt, AsyncWriteExt, BufReader},
    sync::Mutex as AsyncMutex,
};

use super::{
    codec::{open_keys, Codec},
    Side,
};

const CURRENT: Layout = Layout {
    request: "requests.jsonl",
    response: "responses.jsonl",
    request_offset: "requests.offset",
    response_offset: "responses.offset",
};
const LEGACY: Layout = Layout {
    request: "app.log",
    response: "app.out",
    request_offset: "app.idx",
    response_offset: "app.out.idx",
};
const MAX_RECORD: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Layout {
    request: &'static str,
    response: &'static str,
    request_offset: &'static str,
    response_offset: &'static str,
}

impl Layout {
    fn present(self, dir: &Path) -> bool {
        [
            self.request,
            self.response,
            self.request_offset,
            self.response_offset,
        ]
        .iter()
        .any(|name| dir.join(name).exists())
    }
}

pub(super) fn active(dir: &Path) -> bool {
    CURRENT.present(dir) || LEGACY.present(dir)
}

pub(super) struct Files {
    pub(super) input: Log,
    output: Log,
    pub(super) state: AsyncMutex<Cursor>,
    writer: AsyncMutex<()>,
}

pub(super) struct Log {
    path: PathBuf,
    codec: Codec,
}

pub(super) struct Cursor {
    path: PathBuf,
    pub(super) offset: u64,
    pub(super) published: Option<u64>,
}

impl Files {
    pub(super) async fn open(
        configured_key: &str,
        project: &Path,
        dir: &Path,
        side: Side,
        mailbox_key: Option<String>,
    ) -> Result<(Self, File)> {
        tokio::fs::create_dir_all(dir).await?;
        ensure!(
            dir.symlink_metadata()?.is_dir() && !dir.symlink_metadata()?.file_type().is_symlink(),
            "queue directory must be a real directory"
        );
        ensure!(
            !(CURRENT.present(dir) && LEGACY.present(dir)),
            "mixed legacy and current relay queue files in {}",
            dir.display()
        );
        let mailbox = mailbox_key.is_some();
        ensure!(
            !mailbox || !CURRENT.present(dir),
            "mailbox mode requires app.log/app.out"
        );
        let layout = if mailbox || LEGACY.present(dir) {
            LEGACY
        } else {
            CURRENT
        };
        for name in [
            layout.request,
            layout.response,
            layout.request_offset,
            layout.response_offset,
        ] {
            check_regular(&dir.join(name))?;
        }
        let (input, output, offset, lock) = match side {
            Side::Proxy => (
                layout.response,
                layout.request,
                layout.response_offset,
                ".proxy.lock",
            ),
            Side::Server => (
                layout.request,
                layout.response,
                layout.request_offset,
                ".server.lock",
            ),
        };
        let lock_path = dir.join(lock);
        check_regular(&lock_path)?;
        let reader_lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)?;
        FileExt::try_lock_exclusive(&reader_lock)
            .context("relay queue already has an active reader for this role")?;
        let keys = open_keys(configured_key, project, mailbox_key).await?;
        let path = dir.join(offset);
        let offset = match tokio::fs::read_to_string(&path).await {
            Ok(data) => data.trim().parse().context("invalid relay queue offset")?,
            Err(error) if error.kind() == ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        let files = Self {
            input: Log {
                path: dir.join(input),
                codec: Codec::new(input, keys.clone(), mailbox),
            },
            output: Log {
                path: dir.join(output),
                codec: Codec::new(output, keys, mailbox),
            },
            state: AsyncMutex::new(Cursor {
                path,
                offset,
                published: None,
            }),
            writer: AsyncMutex::new(()),
        };
        files
            .input
            .lines(0, 1)
            .await
            .context("check inbound queue encoding")?;
        files
            .output
            .lines(0, 1)
            .await
            .context("check outbound queue encoding")?;
        Ok((files, reader_lock))
    }
}

impl Cursor {
    pub(super) fn commit(&mut self, offset: u64) -> Result<()> {
        write_atomic(&self.path, format!("{offset}\n").as_bytes())?;
        self.offset = offset;
        self.published = None;
        Ok(())
    }
}

impl Files {
    pub(super) async fn append(&self, message: &impl serde::Serialize) -> Result<()> {
        let mut data = self.output.codec.encode(serde_json::to_vec(message)?)?;
        ensure!(
            data.len() < MAX_RECORD,
            "relay queue record exceeds its size limit"
        );
        data.push(b'\n');
        let _guard = self.writer.lock().await;
        check_regular(&self.output.path)?;
        let mut options = tokio::fs::OpenOptions::new();
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .create(true)
            .append(true)
            .open(&self.output.path)
            .await?;
        file.write_all(&data).await?;
        file.sync_data().await?;
        Ok(())
    }
}

impl Log {
    pub(super) async fn sample(
        &self,
        offset: u64,
    ) -> Result<mcpbroker_common::apm::metrics::QueueSample> {
        use tokio::io::AsyncReadExt;
        check_regular(&self.path)?;
        let mut file = match tokio::fs::File::open(&self.path).await {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound && offset == 0 => {
                return Ok(Default::default())
            }
            Err(error) => return Err(error.into()),
        };
        let lag = file.metadata().await?.len().saturating_sub(offset);
        file.seek(SeekFrom::Start(offset)).await?;
        let mut file = file.take(lag.min(1024 * 1024));
        let mut buffer = [0; 8192];
        let mut depth = 0;
        loop {
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            depth += buffer[..read].iter().filter(|byte| **byte == b'\n').count() as u64;
        }
        Ok(mcpbroker_common::apm::metrics::QueueSample { offset, lag, depth })
    }

    pub(super) async fn lines(&self, mut offset: u64, count: usize) -> Result<Vec<(u64, Vec<u8>)>> {
        check_regular(&self.path)?;
        let mut file = match tokio::fs::File::open(&self.path).await {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound && offset == 0 => return Ok(vec![]),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            file.metadata().await?.len() >= offset,
            "queue was truncated below offset {offset}"
        );
        file.seek(SeekFrom::Start(offset)).await?;
        let mut file = BufReader::new(file);
        let mut lines = Vec::new();
        for _ in 0..count {
            use tokio::io::AsyncReadExt;
            let mut line = Vec::new();
            let bytes = (&mut file)
                .take(MAX_RECORD as u64 + 1)
                .read_until(b'\n', &mut line)
                .await?;
            ensure!(
                bytes <= MAX_RECORD,
                "relay queue record exceeds its size limit"
            );
            if !line.ends_with(b"\n") {
                break;
            }
            offset += bytes as u64;
            match self.codec.decode(&line) {
                Ok(record) => lines.push((offset, record)),
                Err(error) if lines.is_empty() => return Err(error).context("decode queue record"),
                Err(_) => break,
            }
        }
        Ok(lines)
    }
}

fn check_regular(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => bail!("queue entry {} must be a regular file", path.display()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
