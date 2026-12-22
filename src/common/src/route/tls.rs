use std::{io::Cursor, sync::Arc};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

use crate::config::{SecretConfig, TlsConfig};

pub fn acceptor(config: &TlsConfig, secrets: &SecretConfig) -> Result<Option<TlsAcceptor>> {
    if !config.enabled() {
        return Ok(None);
    }
    let certificate = STANDARD
        .decode(secrets.resolve(&config.certificate_base64)?.trim())
        .context("decode server.tls.certificate_base64")?;
    let key = STANDARD
        .decode(secrets.resolve(&config.private_key_base64)?.trim())
        .context("decode server.tls.private_key_base64")?;
    ensure!(
        !certificate.is_empty() && !key.is_empty(),
        "server TLS requires both a certificate and a private key"
    );

    let certificates = if certificate.starts_with(b"-----BEGIN") {
        rustls_pemfile::certs(&mut Cursor::new(certificate)).collect::<std::io::Result<Vec<_>>>()?
    } else {
        vec![CertificateDer::from(certificate)]
    };
    let key = if key.starts_with(b"-----BEGIN") {
        rustls_pemfile::private_key(&mut Cursor::new(key))?
            .context("missing TLS private key in PEM")?
    } else {
        PrivateKeyDer::try_from(key)
            .map_err(|message| anyhow::anyhow!("invalid TLS private key: {message}"))?
    };
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(certificates, key)?;
    Ok(Some(TlsAcceptor::from(Arc::new(config))))
}
