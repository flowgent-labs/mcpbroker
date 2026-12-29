use std::num::NonZeroU32;

use aes::Aes256;
use aes_gcm::aead::{rand_core::RngCore, OsRng};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use ring::pbkdf2;
use sha2::Sha512;
use subtle::ConstantTimeEq;

pub(super) struct MailboxEncryption {
    encryption_key: [u8; 32],
    mac_key: [u8; 32],
}

impl MailboxEncryption {
    pub(super) fn new(key: &str) -> Self {
        let password = STANDARD.encode(key);
        let derive = |salt: &[u8]| {
            let mut output = [0; 32];
            pbkdf2::derive(
                pbkdf2::PBKDF2_HMAC_SHA512,
                NonZeroU32::new(210_000).unwrap(),
                salt,
                password.as_bytes(),
                &mut output,
            );
            output
        };
        Self {
            encryption_key: derive(b"mcpq2enc"),
            mac_key: derive(b"mcpq2mac"),
        }
    }

    fn encrypt(&self, mut data: Vec<u8>) -> Result<([u8; 16], Vec<u8>)> {
        let mut iv = [0; 16];
        OsRng.fill_bytes(&mut iv);
        let len = data.len();
        data.resize(len + 16, 0);
        let len = cbc::Encryptor::<Aes256>::new((&self.encryption_key).into(), (&iv).into())
            .encrypt_padded_mut::<Pkcs7>(&mut data, len)
            .map_err(|_| anyhow::anyhow!("encrypt relay queue record"))?
            .len();
        data.truncate(len);
        Ok((iv, data))
    }

    pub(super) fn encode_binary(&self, direction: &[u8], data: Vec<u8>) -> Result<Vec<u8>> {
        let (iv, ciphertext) = self.encrypt(data)?;
        let mut record = Vec::with_capacity(48 + ciphertext.len());
        record.extend_from_slice(&iv);
        record.extend_from_slice(&self.tag(direction, &iv, &ciphertext));
        record.extend_from_slice(&ciphertext);
        Ok(record)
    }

    pub(super) fn decode_binary(&self, direction: &[u8], record: &[u8]) -> Result<Vec<u8>> {
        let (iv, rest) = record
            .split_first_chunk::<16>()
            .context("missing queue IV")?;
        let (tag, ciphertext) = rest
            .split_first_chunk::<32>()
            .context("missing queue tag")?;
        self.decrypt(direction, iv, tag, ciphertext.to_vec())
    }

    fn decrypt(
        &self,
        direction: &[u8],
        iv: &[u8; 16],
        tag: &[u8; 32],
        mut ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>> {
        ensure!(
            bool::from(self.tag(direction, iv, &ciphertext).ct_eq(tag)),
            "queue authentication failed"
        );
        // Authenticate the entire wire record before handing bytes to the cipher.
        let len = cbc::Decryptor::<Aes256>::new((&self.encryption_key).into(), iv.into())
            .decrypt_padded_mut::<Pkcs7>(&mut ciphertext)
            .map_err(|_| anyhow::anyhow!("invalid authenticated queue padding"))?
            .len();
        ciphertext.truncate(len);
        Ok(ciphertext)
    }

    fn tag(&self, direction: &[u8], iv: &[u8; 16], ciphertext: &[u8]) -> [u8; 32] {
        let mut mac = Hmac::<Sha512>::new_from_slice(&self.mac_key).expect("HMAC key length");
        mac.update(direction);
        mac.update(iv);
        mac.update(ciphertext);
        mac.update(&((direction.len() as u64) * 8).to_be_bytes());
        mac.finalize().into_bytes()[..32].try_into().unwrap()
    }
}
