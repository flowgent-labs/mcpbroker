use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{bail, ensure, Context, Result};
use fs2::FileExt;
use mcpbroker_common::utils::fs::write_atomic;
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader},
    sync::Mutex,
};

use super::super::{
    frame,
    record::{record::Body, RpcRecord},
};
use super::{encryption::MailboxEncryption, key, Side, StreamMailbox};

pub(super) const REQUEST: &str = "app.log";
pub(super) const RESPONSE: &str = "app.out";
const REQUEST_OFFSET: &str = "app.idx";
const RESPONSE_OFFSET: &str = "app.out.idx";
const MAX_RECORD: usize = 16 * 1024 * 1024;

pub(super) fn active(dir: &Path) -> bool {
    [REQUEST, RESPONSE, REQUEST_OFFSET, RESPONSE_OFFSET]
        .iter()
        .any(|name| dir.join(name).exists())
}

pub(super) struct Files {
    pub(super) input: Log,
    output: Log,
    pub(super) state: Mutex<Cursor>,
    writer: Mutex<()>,
    pub(super) streams: Option<StreamMailbox>,
}

pub(super) struct Log {
    pub(super) path: PathBuf,
    name: &'static str,
    encryption: Option<Arc<MailboxEncryption>>,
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
            dir.symlink_metadata()?.is_dir(),
            "queue directory must be a real directory"
        );
        for name in [REQUEST, RESPONSE, REQUEST_OFFSET, RESPONSE_OFFSET] {
            check_regular(&dir.join(name))?;
        }
        let (input, output, offset, lock) = match side {
            Side::Proxy => (RESPONSE, REQUEST, RESPONSE_OFFSET, ".proxy.lock"),
            Side::Server => (REQUEST, RESPONSE, REQUEST_OFFSET, ".server.lock"),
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
        let mailbox = mailbox_key.is_some();
        let encryption = key::encryption(configured_key, project, mailbox_key).await?;
        let path = dir.join(offset);
        let offset = match tokio::fs::read_to_string(&path).await {
            Ok(data) => data.trim().parse().context("invalid relay queue offset")?,
            Err(error) if error.kind() == ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        let files = Self {
            streams: mailbox.then(|| StreamMailbox::new(dir, encryption.clone())),
            input: Log::new(dir.join(input), input, encryption.clone()),
            output: Log::new(dir.join(output), output, encryption),
            state: Mutex::new(Cursor {
                path,
                offset,
                published: None,
            }),
            writer: Mutex::new(()),
        };
        files
            .input
            .records(0, 1)
            .await
            .context("check inbound binary queue encoding")?;
        files
            .output
            .records(0, 1)
            .await
            .context("check outbound binary queue encoding")?;
        files.output.check_end().await?;
        if offset != 0 {
            files
                .input
                .records(offset, 1)
                .await
                .context("check inbound queue offset")?;
        }
        Ok((files, reader_lock))
    }

    pub(super) async fn append(&self, message: &impl serde::Serialize) -> Result<()> {
        let _guard = self.writer.lock().await;
        let record = RpcRecord::from_rpc(message)?;
        check_regular(&self.output.path)?;
        let mut options = tokio::fs::OpenOptions::new();
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .create(true)
            .append(true)
            .open(&self.output.path)
            .await?;
        let offset = file.metadata().await?.len();
        let frame = frame::encode(
            Body::Rpc(record),
            self.output.encryption.as_deref(),
            self.output.context(offset).as_bytes(),
            MAX_RECORD,
        )?;
        file.write_all(&frame).await?;
        file.sync_data().await?;
        Ok(())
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

impl Log {
    pub(super) fn new(
        path: PathBuf,
        name: &'static str,
        encryption: Option<Arc<MailboxEncryption>>,
    ) -> Self {
        Self {
            path,
            name,
            encryption,
        }
    }

    fn context(&self, offset: u64) -> String {
        format!("mcpbroker-file-rpc/{}/{offset}", self.name)
    }

    fn decode(&self, offset: u64, payload: &[u8]) -> Result<Vec<u8>> {
        let Body::Rpc(record) = frame::decode(
            payload,
            self.encryption.as_deref(),
            self.context(offset).as_bytes(),
        )?
        else {
            bail!("expected an RPC relay record");
        };
        record.into_json()
    }

    pub(super) async fn open(&self) -> Result<Option<tokio::fs::File>> {
        check_regular(&self.path)?;
        match tokio::fs::File::open(&self.path).await {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn records(
        &self,
        mut offset: u64,
        count: usize,
    ) -> Result<Vec<(u64, Vec<u8>)>> {
        let Some(mut file) = self.open().await? else {
            ensure!(offset == 0, "relay queue is missing at offset {offset}");
            return Ok(Vec::new());
        };
        ensure!(
            file.metadata().await?.len() >= offset,
            "queue was truncated below offset {offset}"
        );
        file.seek(SeekFrom::Start(offset)).await?;
        let mut reader = BufReader::new(file);
        let mut records = Vec::new();
        let mut batch_bytes: usize = 0;
        for _ in 0..count {
            let (size, prefix) = match frame::read_length(&mut reader, MAX_RECORD).await {
                Ok(Some(length)) => length,
                Ok(None) => break,
                Err(error) if records.is_empty() => return Err(error),
                Err(_) => break,
            };
            if !records.is_empty() && batch_bytes + size > 2 * MAX_RECORD {
                break;
            }
            let mut bytes = vec![0; size];
            match reader.read_exact(&mut bytes).await {
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => break,
                Err(error) => return Err(error.into()),
            }
            let record = match self.decode(offset, &bytes) {
                Ok(record) => record,
                Err(error) if records.is_empty() => {
                    return Err(error).context("decode binary relay record");
                }
                Err(_) => break,
            };
            batch_bytes += size;
            offset += (prefix + size) as u64;
            records.push((offset, record));
        }
        Ok(records)
    }

    pub(super) async fn scan(
        &self,
        file: tokio::fs::File,
        mut offset: u64,
        limit: u64,
        mut visit: impl FnMut(u64),
    ) -> Result<u64> {
        let mut reader = BufReader::new(file);
        reader.seek(SeekFrom::Start(offset)).await?;
        while offset < limit {
            let Some((size, prefix)) = frame::read_length(&mut reader, MAX_RECORD).await? else {
                break;
            };
            let next = offset + (prefix + size) as u64;
            if next > limit {
                break;
            }
            visit(offset);
            reader.seek(SeekFrom::Current(size as i64)).await?;
            offset = next;
        }
        Ok(offset)
    }

    async fn check_end(&self) -> Result<()> {
        if let Some(file) = self.open().await? {
            let length = file.metadata().await?.len();
            let end = self.scan(file, 0, length, |_| {}).await?;
            ensure!(
                end == length,
                "relay queue has an incomplete last record; stop both peers and archive the queue"
            );
        }
        Ok(())
    }

    pub(super) async fn sample(
        &self,
        offset: u64,
    ) -> Result<mcpbroker_common::apm::metrics::QueueSample> {
        let Some(file) = self.open().await? else {
            ensure!(offset == 0, "relay queue is missing at offset {offset}");
            return Ok(Default::default());
        };
        let lag = file.metadata().await?.len().saturating_sub(offset);
        let mut depth = 0;
        self.scan(file, offset, offset + lag.min(1024 * 1024), |_| depth += 1)
            .await?;
        Ok(mcpbroker_common::apm::metrics::QueueSample { offset, lag, depth })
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
