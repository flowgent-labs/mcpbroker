use std::{collections::BTreeMap, fs::OpenOptions, process::Stdio, time::Duration};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use tokio::{
    process::{Child, Command},
    sync::Mutex,
};

use mcpbroker_common::{
    config::Config, model::Manifest, route::vms::INVENTORY_TOKEN_ENV, utils::fs::write_atomic,
};

use super::{
    artifact_credentials, inventory_token, read_inventory, render, timeout, workload_dir,
    workload_name, BrokerDeployer, HostPortsExhausted, SecretMount, StartedBroker,
};

#[derive(Default)]
pub struct HostBrokerDeployer {
    children: Mutex<BTreeMap<String, HostWorkload>>,
}

struct HostWorkload {
    child: Child,
    endpoint: String,
}

#[async_trait]
impl BrokerDeployer for HostBrokerDeployer {
    async fn running(&self, name: &str, _config: &Config) -> Result<bool> {
        let mut children = self.children.lock().await;
        match children.get_mut(name) {
            Some(workload) => Ok(workload.child.try_wait()?.is_none()),
            None => Ok(false),
        }
    }

    async fn start(
        &self,
        manifest: &Manifest,
        config: &Config,
        secret: Option<&SecretMount>,
    ) -> Result<StartedBroker> {
        let name = &manifest.metadata.name;
        let mut children = self.children.lock().await;
        if let Some(workload) = children.get_mut(name) {
            if workload.child.try_wait()?.is_none() {
                return Ok(StartedBroker {
                    endpoint: workload.endpoint.clone(),
                    native_tools: None,
                });
            }
            children.remove(name);
        }
        let workload = workload_name(name);
        let dir = workload_dir(&workload);
        tokio::fs::create_dir_all(&dir).await?;
        let dir = tokio::fs::canonicalize(dir).await?;
        let binary = std::env::current_exe()?;
        let manifest_path = dir.join("manifest.yaml");
        let config_path = dir.join("config.yaml");
        let ready_path = dir.join("listen");
        match tokio::fs::remove_file(&ready_path).await {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let port = config
            .broker
            .deploy
            .host
            .ports()?
            .find(|port| {
                std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, *port)).is_ok()
            })
            .ok_or(HostPortsExhausted)?;
        let public = config.broker.deploy.endpoint(name);
        let (rendered, data) = render(manifest, config, port, true, public.as_deref())?;
        write_atomic(&config_path, &rendered)?;
        write_atomic(&manifest_path, &data)?;
        if let Some(secret) = secret {
            write_atomic(&secret.path, secret.contents.as_bytes())?;
        }
        let log = OpenOptions::new()
            .append(true)
            .create(true)
            .open(dir.join("broker.log"))?;
        let mut command = Command::new(binary);
        command
            .env_clear()
            .envs(std::env::vars_os().filter(|(key, _)| {
                [
                    "PATH",
                    "HOME",
                    "SystemRoot",
                    "WINDIR",
                    "LANG",
                    "TMP",
                    "TEMP",
                    "SSL_CERT_FILE",
                    "SSL_CERT_DIR",
                    "NO_PROXY",
                    "HTTP_PROXY",
                    "HTTPS_PROXY",
                ]
                .iter()
                .any(|base| key.eq_ignore_ascii_case(base))
            }));

        let token = inventory_token(manifest);
        if let Some(token) = &token {
            command.env(INVENTORY_TOKEN_ENV, token);
        }
        command
            .envs(artifact_credentials(config)?)
            .args(["broker", "-f"])
            .arg(&manifest_path)
            .arg("--config")
            .arg(&config_path)
            .env("MCP_BROKER_READY_FILE", &ready_path)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true);
        let mut child = command.spawn().context("start broker subprocess")?;
        let listen = tokio::time::timeout(timeout(config), async {
            loop {
                if let Ok(value) = tokio::fs::read_to_string(&ready_path).await {
                    break Ok::<_, anyhow::Error>(value.parse::<std::net::SocketAddr>()?);
                }
                ensure!(child.try_wait()?.is_none(), "broker exited during startup");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("broker subprocess readiness timed out")??;
        let endpoint = format!("http://{listen}/mcp");
        let native_tools = read_inventory(&endpoint, token.as_deref()).await?;
        children.insert(
            name.clone(),
            HostWorkload {
                child,
                endpoint: endpoint.clone(),
            },
        );
        Ok(StartedBroker {
            endpoint,
            native_tools,
        })
    }

    async fn stop(&self, name: &str, _config: &Config) -> Result<()> {
        let mut children = self.children.lock().await;
        if let Some(workload) = children.get_mut(name) {
            if workload.child.try_wait()?.is_none() {
                workload.child.kill().await?;
            }
            children.remove(name);
        }
        Ok(())
    }
}
