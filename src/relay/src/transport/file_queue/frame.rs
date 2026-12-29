use std::io::ErrorKind;

use anyhow::{ensure, Context, Result};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAGIC: &[u8; 4] = b"MBQ1";
pub(super) const HEADER_BYTES: usize = 9;

#[derive(Clone, Copy)]
#[repr(u8)]
pub(super) enum Kind {
    Rpc = 1,
    Tcp = 2,
}

pub(super) fn encode(kind: Kind, payload: &[u8]) -> Result<Vec<u8>> {
    let size = u32::try_from(payload.len())?.to_be_bytes();
    let mut record = Vec::with_capacity(HEADER_BYTES + payload.len());
    record.extend_from_slice(MAGIC);
    record.push(kind as u8);
    record.extend_from_slice(&size);
    record.extend_from_slice(payload);
    Ok(record)
}

fn length(header: &[u8; HEADER_BYTES], kind: Kind, limit: usize) -> Result<usize> {
    ensure!(
        &header[..4] == MAGIC && header[4] == kind as u8,
        "invalid binary relay record header"
    );
    let len = u32::from_be_bytes(header[5..].try_into()?) as usize;
    ensure!(
        len > 0 && len <= limit,
        "relay record length is outside its limit"
    );
    Ok(len)
}

pub(super) fn payload(record: &[u8], kind: Kind, limit: usize) -> Result<&[u8]> {
    let (header, payload) = record
        .split_first_chunk::<HEADER_BYTES>()
        .context("short relay record")?;
    ensure!(
        payload.len() == length(header, kind, limit)?,
        "incomplete relay record payload"
    );
    Ok(payload)
}

pub(super) async fn read_header(
    reader: &mut (impl AsyncRead + Unpin),
    kind: Kind,
    limit: usize,
) -> Result<Option<usize>> {
    let mut header = [0; HEADER_BYTES];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    ensure!(header[0] == MAGIC[0], "expected an MBQ1 binary relay queue");
    match reader.read_exact(&mut header[1..]).await {
        Ok(_) => Ok(Some(length(&header, kind, limit)?)),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(None),
        Err(error) => Err(error.into()),
    }
}
