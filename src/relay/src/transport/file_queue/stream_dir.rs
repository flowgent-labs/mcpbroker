use std::{fs::File, io, os::fd::OwnedFd, path::Path};

use anyhow::{ensure, Result};
use nix::{
    errno::Errno,
    fcntl::{open, openat, renameat, AtFlags, OFlag},
    sys::stat::{fstat, fstatat, Mode, SFlag},
    unistd::{unlinkat, UnlinkatFlags},
};
use uuid::Uuid;

pub(super) struct StreamDir(OwnedFd);

impl StreamDir {
    pub(super) fn open(mailbox: &Path, id: Uuid) -> Result<Self> {
        let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let mailbox = open(mailbox, flags, Mode::empty())?;
        let streams = openat(&mailbox, "tcp-streams", flags, Mode::empty())?;
        let session = openat(&streams, id.to_string().as_str(), flags, Mode::empty())?;
        Ok(Self(session))
    }

    pub(super) fn exists(&self, name: &str) -> Result<bool> {
        match fstatat(&self.0, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(stat) if stat.st_nlink == 0 => Ok(false),
            Ok(stat) => {
                ensure!(
                    (SFlag::from_bits_truncate(stat.st_mode) & SFlag::S_IFMT) == SFlag::S_IFREG
                        && stat.st_nlink == 1,
                    "invalid TCP queue record file"
                );
                Ok(true)
            }
            Err(Errno::ENOENT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn alive(&self) -> Result<bool> {
        Ok(fstat(&self.0)?.st_nlink > 0)
    }

    pub(super) fn read(&self, name: &str) -> Result<tokio::fs::File> {
        let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        let file = File::from(openat(&self.0, name, flags, Mode::empty())?);
        ensure!(file.metadata()?.is_file(), "invalid TCP queue record file");
        Ok(tokio::fs::File::from_std(file))
    }

    pub(super) fn create(&self, name: &str) -> Result<tokio::fs::File> {
        let flags = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_CLOEXEC;
        let file = openat(&self.0, name, flags, Mode::from_bits_truncate(0o640))?;
        Ok(tokio::fs::File::from_std(File::from(file)))
    }

    pub(super) fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        renameat(&self.0, from, &self.0, to).map_err(Into::into)
    }

    pub(super) fn remove(&self, name: &str) -> io::Result<()> {
        unlinkat(&self.0, name, UnlinkatFlags::NoRemoveDir).map_err(Into::into)
    }
}
