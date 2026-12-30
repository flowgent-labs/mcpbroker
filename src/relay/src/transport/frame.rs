use std::io::ErrorKind;

use anyhow::{ensure, Context, Result};
use prost::Message;
use tokio::io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use super::{
    file_queue::encryption::MailboxEncryption,
    record::{frame::Payload, record::Body, tcp_record, EndOfStream, Frame, Record, TcpRecord},
};

pub(super) const MAX_PREFIX_BYTES: usize = 5;
pub(super) const TCP_CHUNK_BYTES: usize = 128 * 1024;
pub(super) const MAX_TCP_RECORD: usize = TCP_CHUNK_BYTES + 128;

pub(super) async fn copy_tcp(
    raw: impl AsyncRead + AsyncWrite + Unpin,
    framed: impl AsyncRead + AsyncWrite + Unpin,
) -> Result<(usize, usize)> {
    let (mut source, mut destination) = io::split(raw);
    let (reader, mut writer) = io::split(framed);
    let send = async {
        let mut total = 0;
        let mut buffer = vec![0; TCP_CHUNK_BYTES];
        for sequence in 0.. {
            let n = source.read(&mut buffer).await?;
            let packet = tcp_record(sequence, &buffer[..n]);
            writer
                .write_all(&encode(packet, None, &[], MAX_TCP_RECORD)?)
                .await?;
            writer.flush().await?;
            total += n;
            if sequence == 0 && n > 0 {
                tracing::debug!(
                    bytes = n,
                    direction = "raw_to_framed",
                    "CONNECT first TCP payload transferred"
                );
            }
            if n == 0 {
                break;
            }
        }
        Ok::<_, anyhow::Error>(total)
    };
    let receive = async {
        let mut total = 0;
        let mut reader = BufReader::new(reader);
        for sequence in 0.. {
            let (size, _) = read_length(&mut reader, MAX_TCP_RECORD)
                .await?
                .context("CONNECT closed before the end-of-stream frame")?;
            let mut record = vec![0; size];
            reader.read_exact(&mut record).await?;
            match tcp_payload(decode(&record, None, &[])?, sequence)? {
                Some(data) => {
                    destination.write_all(&data).await?;
                    total += data.len();
                    if sequence == 0 && !data.is_empty() {
                        tracing::debug!(
                            bytes = data.len(),
                            direction = "framed_to_raw",
                            "CONNECT first TCP payload transferred"
                        );
                    }
                }
                None => {
                    destination.shutdown().await?;
                    break;
                }
            }
        }
        Ok::<_, anyhow::Error>(total)
    };
    tokio::try_join!(send, receive)
}

pub(super) fn tcp_record(sequence: u64, bytes: &[u8]) -> Body {
    Body::Tcp(TcpRecord {
        sequence,
        payload: Some(if bytes.is_empty() {
            tcp_record::Payload::Eof(EndOfStream {})
        } else {
            tcp_record::Payload::Data(bytes.to_vec())
        }),
    })
}

pub(super) fn tcp_payload(record: Body, sequence: u64) -> Result<Option<Vec<u8>>> {
    let Body::Tcp(packet) = record else {
        anyhow::bail!("expected a TCP relay record")
    };
    ensure!(packet.sequence == sequence, "invalid TCP record sequence");
    match packet.payload {
        Some(tcp_record::Payload::Data(data)) if (1..=TCP_CHUNK_BYTES).contains(&data.len()) => {
            Ok(Some(data))
        }
        Some(tcp_record::Payload::Eof(_)) => Ok(None),
        _ => anyhow::bail!("invalid TCP stream record"),
    }
}

pub(super) fn encode(
    body: Body,
    encryption: Option<&MailboxEncryption>,
    context: &[u8],
    limit: usize,
) -> Result<Vec<u8>> {
    let record = Record { body: Some(body) };
    let payload = match encryption {
        Some(key) => Payload::SealedRecord(key.seal(context, record.encode_to_vec())?),
        None => Payload::Record(record),
    };
    let frame = Frame {
        payload: Some(payload),
    };
    check_length(frame.encoded_len(), limit)?;
    Ok(frame.encode_length_delimited_to_vec())
}

pub(super) fn decode(
    payload: &[u8],
    encryption: Option<&MailboxEncryption>,
    context: &[u8],
) -> Result<Body> {
    let record = match (Frame::decode(payload)?.payload, encryption) {
        (Some(Payload::SealedRecord(sealed)), Some(key)) => {
            let record = key.open(context, sealed)?;
            Record::decode(record.as_slice())?
        }
        (Some(Payload::Record(record)), None) => record,
        (Some(Payload::Record(_)), Some(_)) => anyhow::bail!("expected an encrypted relay record"),
        (Some(Payload::SealedRecord(_)), None) => {
            anyhow::bail!("relay record requires a mailbox key")
        }
        (None, _) => anyhow::bail!("missing relay frame payload"),
    };
    record.body.context("missing relay record body")
}

pub(super) fn delimited_payload(mut record: &[u8], limit: usize) -> Result<&[u8]> {
    let length = prost::decode_length_delimiter(&mut record)?;
    check_length(length, limit)?;
    ensure!(record.len() == length, "invalid relay frame length");
    Ok(record)
}

pub(super) async fn read_length(
    reader: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> Result<Option<(usize, usize)>> {
    let mut prefix = [0; MAX_PREFIX_BYTES];
    for index in 0..prefix.len() {
        let byte = match reader.read_u8().await {
            Ok(byte) => byte,
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        prefix[index] = byte;
        if byte & 0x80 == 0 {
            let prefix = &prefix[..=index];
            let length = prost::decode_length_delimiter(prefix)?;
            check_length(length, limit)?;
            return Ok(Some((length, prefix.len())));
        }
    }
    anyhow::bail!("invalid relay frame length delimiter")
}

fn check_length(length: usize, limit: usize) -> Result<()> {
    ensure!(
        (1..=limit).contains(&length),
        "relay record length is outside its limit"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::record::{tcp_record, TcpRecord};

    #[tokio::test]
    async fn reads_protobuf_frames_and_waits_for_partial_delimiters() -> Result<()> {
        let packet = TcpRecord {
            sequence: 7,
            payload: Some(tcp_record::Payload::Data(vec![0; 256])),
        };
        let encoded = encode(Body::Tcp(packet.clone()), None, b"", 1024)?;
        let mut reader = encoded.as_slice();
        let (length, prefix) = read_length(&mut reader, 1024).await?.unwrap();
        assert_eq!(length + prefix, encoded.len());
        assert_eq!(decode(reader, None, b"")?, Body::Tcp(packet));
        assert!(read_length(&mut &encoded[..1], 1024).await?.is_none());
        assert!(read_length(&mut encoded.as_slice(), 16).await.is_err());
        assert!(delimited_payload(&encoded[..encoded.len() - 1], 1024).is_err());
        Ok(())
    }
}
