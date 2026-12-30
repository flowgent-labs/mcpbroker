use std::num::NonZeroU32;

use aes_gcm::{
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload},
    Aes256Gcm, Nonce,
};
use anyhow::{anyhow, Context, Result};
use ring::pbkdf2;

use super::super::record::SealedRecord;

pub(in crate::transport) struct MailboxEncryption(Aes256Gcm);

impl MailboxEncryption {
    pub(in crate::transport) fn new(key: &str) -> Self {
        let mut derived = [0; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA512,
            NonZeroU32::new(210_000).unwrap(),
            b"mcpbroker-file-psk",
            key.as_bytes(),
            &mut derived,
        );
        Self(Aes256Gcm::new((&derived).into()))
    }

    pub(in crate::transport) fn seal(&self, context: &[u8], data: Vec<u8>) -> Result<SealedRecord> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ciphertext = self
            .0
            .encrypt(
                &nonce,
                Payload {
                    msg: &data,
                    aad: context,
                },
            )
            .map_err(|_| anyhow!("encrypt relay queue record"))?;
        Ok(SealedRecord {
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }

    pub(in crate::transport) fn open(
        &self,
        context: &[u8],
        record: SealedRecord,
    ) -> Result<Vec<u8>> {
        let bytes: [u8; 12] = record
            .nonce
            .try_into()
            .ok()
            .context("invalid relay queue nonce length")?;
        self.0
            .decrypt(
                Nonce::from_slice(&bytes),
                Payload {
                    msg: &record.ciphertext,
                    aad: context,
                },
            )
            .map_err(|_| anyhow!("queue authentication failed"))
    }
}
