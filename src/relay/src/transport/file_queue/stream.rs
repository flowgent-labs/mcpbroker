use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{sleep, timeout},
};
use uuid::Uuid;

#[cfg(unix)]
use super::stream_dir::StreamDir;
use super::{
    encryption::MailboxEncryption,
    frame::{self, Kind, HEADER_BYTES},
    Side,
};

#[cfg(not(unix))]
struct StreamDir;

#[cfg(not(unix))]
impl StreamDir {
    fn open(_mailbox: &Path, _id: Uuid) -> Result<Self> {
        anyhow::bail!("database FILE relay requires Unix filesystem support")
    }
    fn exists(&self, _name: &str) -> Result<bool> {
        unreachable!()
    }
    fn alive(&self) -> Result<bool> {
        unreachable!()
    }
    fn create(&self, _name: &str) -> Result<fs::File> {
        unreachable!()
    }
    fn read(&self, _name: &str) -> Result<fs::File> {
        unreachable!()
    }
    fn rename(&self, _from: &str, _to: &str) -> std::io::Result<()> {
        unreachable!()
    }
    fn remove(&self, _name: &str) -> std::io::Result<()> {
        unreachable!()
    }
}

const CHUNK_BYTES: usize = 128 * 1024;
const MAX_RECORD: usize = CHUNK_BYTES + 128;
const IDLE: Duration = Duration::from_secs(600);

/// Two ordered, bounded file queues per live stream. A consumer acknowledges a
/// record by removing its slot after writing its bytes to the destination.
#[derive(Clone)]
pub struct StreamMailbox {
    root: PathBuf,
    encryption: Arc<MailboxEncryption>,
    capacity: Arc<Semaphore>,
}

pub(crate) struct Session {
    id: Uuid,
    dir: StreamDir,
    encryption: Arc<MailboxEncryption>,
    side: Side,
    cleanup: Option<PathBuf>,
    _permit: OwnedSemaphorePermit,
}

impl StreamMailbox {
    pub(super) fn new(mailbox: &Path, encryption: Arc<MailboxEncryption>) -> Self {
        Self {
            root: mailbox.join("tcp-streams"),
            encryption,
            capacity: Arc::new(Semaphore::new(128)),
        }
    }

    pub(crate) async fn prepare(&self) -> Result<()> {
        match fs::create_dir(&self.root).await {
            Ok(()) => inherit_directory_permissions(&self.root).await?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(
            fs::symlink_metadata(&self.root).await?.is_dir(),
            "invalid TCP mailbox"
        );
        // The bridge holds the exclusive queue reader lock by this point.
        let mut entries = fs::read_dir(&self.root).await?;
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_dir()
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| Uuid::parse_str(name).is_ok())
            {
                fs::remove_dir_all(entry.path()).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn create(&self, id: Uuid) -> Result<Session> {
        let permit = self.permit()?;
        let path = self.root.join(id.to_string());
        fs::create_dir(&path).await?;
        let result = async {
            inherit_directory_permissions(&path).await?;
            self.session(id, Side::Proxy, permit, Some(path.clone()))
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_dir_all(&path).await;
        }
        result
    }

    pub(crate) async fn claim(&self, id: Uuid) -> Result<Session> {
        let session = self.session(id, Side::Server, self.permit()?, None)?;
        session.dir.create("claimed")?;
        Ok(session)
    }

    fn permit(&self) -> Result<OwnedSemaphorePermit> {
        self.capacity
            .clone()
            .try_acquire_owned()
            .context("TCP relay capacity reached")
    }

    fn session(
        &self,
        id: Uuid,
        side: Side,
        permit: OwnedSemaphorePermit,
        cleanup: Option<PathBuf>,
    ) -> Result<Session> {
        Ok(Session {
            id,
            dir: StreamDir::open(self.root.parent().context("missing TCP mailbox")?, id)?,
            encryption: self.encryption.clone(),
            side,
            cleanup,
            _permit: permit,
        })
    }
}

async fn inherit_directory_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let parent = path.parent().context("TCP queue has no parent directory")?;
        let mode = fs::metadata(parent).await?.permissions().mode();
        fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o2777)).await?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl Session {
    pub(crate) async fn transfer(self, socket: impl AsyncRead + AsyncWrite + Unpin) {
        let (source, dest) = tokio::io::split(socket);
        let (send, receive) = if self.side == Side::Proxy {
            ("up", "down")
        } else {
            ("down", "up")
        };
        if let Err(error) = tokio::try_join!(self.send(source, send), self.receive(dest, receive)) {
            tracing::debug!(%error, direction = send, "FILE relay TCP stream closed with an error");
            let _ = self.dir.create("aborted");
        }
    }

    fn context(&self, direction: &str) -> String {
        format!("mcpbroker-tcp-v1/{}/{direction}", self.id)
    }

    async fn send(&self, mut socket: impl AsyncRead + Unpin, direction: &str) -> Result<()> {
        let context = self.context(direction);
        let mut packet = vec![0; CHUNK_BYTES];
        for seq in 0_u64.. {
            let count = timeout(IDLE, socket.read(&mut packet)).await??;
            let slot = format!("{direction}.{seq:016x}");
            let stage = format!("{slot}.pending");
            let mut plain = seq.to_be_bytes().to_vec();
            plain.push(u8::from(count == 0));
            plain.extend_from_slice(&packet[..count]);
            let encrypted = self.encryption.encode_binary(context.as_bytes(), plain)?;
            let record = frame::encode(Kind::Tcp, &encrypted)?;
            let mut file = self.dir.create(&stage)?;
            file.write_all(&record).await?;
            file.flush().await?;
            self.dir.rename(&stage, &slot)?;
            self.wait_for(&slot, false).await?;
            if count == 0 {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn receive(&self, mut socket: impl AsyncWrite + Unpin, direction: &str) -> Result<()> {
        let context = self.context(direction);
        for seq in 0_u64.. {
            let slot = format!("{direction}.{seq:016x}");
            self.wait_for(&slot, true).await?;
            let mut record = Vec::new();
            self.dir
                .read(&slot)?
                .take((HEADER_BYTES + MAX_RECORD) as u64 + 1)
                .read_to_end(&mut record)
                .await?;
            let encrypted = frame::payload(&record, Kind::Tcp, MAX_RECORD)?;
            let packet = self
                .encryption
                .decode_binary(context.as_bytes(), encrypted)?;
            ensure!(
                packet.get(..8) == Some(seq.to_be_bytes().as_slice()),
                "invalid TCP record sequence"
            );
            let bytes = packet.get(9..).context("invalid TCP record payload")?;
            let eof = match packet[8] {
                0 if !bytes.is_empty() && bytes.len() <= CHUNK_BYTES => {
                    timeout(IDLE, socket.write_all(bytes)).await??;
                    false
                }
                1 if bytes.is_empty() => {
                    timeout(IDLE, socket.shutdown()).await??;
                    true
                }
                _ => anyhow::bail!("invalid TCP stream record type"),
            };
            self.dir.remove(&slot)?;
            if eof {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn wait_for(&self, slot: &str, present: bool) -> Result<()> {
        timeout(IDLE, async {
            let mut poll = Duration::from_millis(10);
            loop {
                ensure!(
                    self.dir.alive()? && !self.dir.exists("aborted")?,
                    "TCP stream closed"
                );
                if self.dir.exists(slot)? == present {
                    return Ok(());
                }
                sleep(poll).await;
                poll = (2 * poll).min(Duration::from_millis(100));
            }
        })
        .await?
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(path) = &self.cleanup {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::transport::file_queue::key;

    #[tokio::test]
    async fn binary_slots_transfer_multiple_records_and_preserve_half_close() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let keys = key::encryption("", directory.path(), Some("file-stream-fixture".into()))
            .await?
            .context("missing fixture mailbox key")?;
        let mailbox = StreamMailbox::new(directory.path(), keys);
        mailbox.prepare().await?;
        let id = Uuid::new_v4();
        let bridge = mailbox.create(id).await?;
        let server = mailbox.claim(id).await?;
        assert!(mailbox.claim(id).await.is_err());
        let (mut client, client_wire) = tokio::io::duplex(4096);
        let (mut target, server_wire) = tokio::io::duplex(4096);
        let request: Vec<u8> = (0..CHUNK_BYTES * 2 + 17).map(|index| index as u8).collect();
        timeout(Duration::from_secs(15), async {
            tokio::try_join!(
                async {
                    bridge.transfer(client_wire).await;
                    Ok::<_, anyhow::Error>(())
                },
                async {
                    server.transfer(server_wire).await;
                    Ok(())
                },
                async {
                    client.write_all(&request).await?;
                    client.shutdown().await?;
                    let mut reply = Vec::new();
                    client.read_to_end(&mut reply).await?;
                    assert_eq!(reply, b"response after request EOF");
                    Ok(())
                },
                async {
                    let mut received = Vec::new();
                    target.read_to_end(&mut received).await?;
                    assert_eq!(received, request);
                    target.write_all(b"response after request EOF").await?;
                    target.shutdown().await?;
                    Ok(())
                }
            )?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        assert!(!mailbox.root.join(id.to_string()).exists());
        Ok(())
    }
}
