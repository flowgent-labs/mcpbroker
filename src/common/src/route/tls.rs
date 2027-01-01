use std::{
    fs::File,
    io::{BufReader, Cursor},
    sync::Arc,
};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

use crate::config::{Secrets, TlsConfig};

pub fn acceptor(config: &TlsConfig, secrets: &Secrets) -> Result<Option<TlsAcceptor>> {
    acceptor_with_client_ca(config, secrets, None)
}

pub fn acceptor_with_client_ca(
    config: &TlsConfig,
    secrets: &Secrets,
    client_ca: Option<&str>,
) -> Result<Option<TlsAcceptor>> {
    if !config.enabled() {
        return Ok(None);
    }
    let certificate = STANDARD
        .decode(config.certificate_base64.trim())
        .context("decode server.tls.certificate_base64")?;
    let key = STANDARD
        .decode(secrets.resolve(&config.secret_ref)?.trim())
        .context("decode private key from server.tls.secret_ref")?;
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
    let builder = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?;
    let builder = if let Some(ca) = client_ca {
        let mut roots = rustls::RootCertStore::empty();
        for certificate in tunnel_certificates(ca)? {
            roots.add(certificate)?;
        }
        builder.with_client_cert_verifier(
            rustls::server::WebPkiClientVerifier::builder(Arc::new(roots)).build()?,
        )
    } else {
        builder.with_no_client_auth()
    };
    let config = builder.with_single_cert(certificates, key)?;
    Ok(Some(TlsAcceptor::from(Arc::new(config))))
}

pub fn tunnel_certificates(value: &str) -> Result<Vec<CertificateDer<'static>>> {
    let mut source: Box<dyn std::io::BufRead> = if value.starts_with("-----BEGIN CERTIFICATE-----")
    {
        Box::new(value.as_bytes())
    } else {
        Box::new(BufReader::new(File::open(value)?))
    };
    Ok(rustls_pemfile::certs(&mut source).collect::<std::io::Result<_>>()?)
}
