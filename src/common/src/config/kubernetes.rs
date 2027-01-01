use std::{io::BufReader, path::Path};

use anyhow::{Context, Result};
use kube::{
    config::{KubeConfigOptions, Kubeconfig},
    Client, Config,
};

pub async fn kubernetes_client(auth: &Path) -> Result<Client> {
    let config = if auth.as_os_str().is_empty() {
        Config::incluster().context("load in-cluster Kubernetes credentials")?
    } else if auth.is_dir() {
        let host = std::env::var("KUBERNETES_SERVICE_HOST")
            .unwrap_or_else(|_| "kubernetes.default.svc".into());
        let port = std::env::var("KUBERNETES_SERVICE_PORT").unwrap_or_else(|_| "443".into());
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let mut config = Config::new(format!("https://{host}:{port}").parse()?);
        let ca = std::fs::File::open(auth.join("ca.crt")).context("open service-account CA")?;
        let certificates = rustls_pemfile::certs(&mut BufReader::new(ca))
            .map(|certificate| certificate.map(|value| value.to_vec()))
            .collect::<std::io::Result<Vec<_>>>()?;
        anyhow::ensure!(!certificates.is_empty(), "service-account CA file is empty");
        config.root_cert = Some(certificates);
        let token = auth.join("token");
        anyhow::ensure!(token.is_file(), "service-account token file is missing");
        config.auth_info.token_file = Some(token.to_string_lossy().into_owned());
        if let Ok(namespace) = std::fs::read_to_string(auth.join("namespace")) {
            config.default_namespace = namespace.trim().to_owned();
        }
        config
    } else {
        let kubeconfig = Kubeconfig::read_from(auth).context("read configured kubeconfig")?;
        Config::from_custom_kubeconfig(kubeconfig, &KubeConfigOptions::default()).await?
    };
    Ok(Client::try_from(config)?)
}
