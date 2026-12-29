use std::{collections::BTreeMap, fs::OpenOptions, process::Stdio, time::Duration};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use tokio::{
    process::{Child, Command},
    sync::Mutex,
};

use mcpbroker_common::{config::Config, model::Manifest, utils::fs::write_atomic};

use super::{render, timeout, workload_name, BrokerDeployer, SecretMount};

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
    ) -> Result<String> {
        let name = &manifest.metadata.name;
        let mut children = self.children.lock().await;
        if let Some(workload) = children.get_mut(name) {
            if workload.child.try_wait()?.is_none() {
                return Ok(workload.endpoint.clone());
            }
            children.remove(name);
        }
        let workload = workload_name(name);
        let dir = config.broker.deploy.state_dir.join(&workload);
        tokio::fs::create_dir_all(&dir).await?;
        let dir = tokio::fs::canonicalize(dir).await?;
        let binary = dir.join(if cfg!(windows) {
            format!("{workload}.exe")
        } else {
            workload
        });
        match tokio::fs::remove_file(&binary).await {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let executable = std::env::current_exe()?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(executable, &binary)?;
        #[cfg(windows)]
        tokio::fs::copy(executable, &binary).await?;
        let manifest_path = dir.join("manifest.yaml");
        let config_path = dir.join("config.yaml");
        let ready_path = dir.join("listen");
        match tokio::fs::remove_file(&ready_path).await {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let (rendered, data) = render(manifest, config, 0, true, None)?;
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
                    || config
                        .broker
                        .deploy
                        .workload_env
                        .iter()
                        .any(|name| key == name.as_str())
            }));

        command
            .args(["--config"])
            .arg(&config_path)
            .args(["broker", "--manifest"])
            .arg(&manifest_path)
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
        children.insert(
            name.clone(),
            HostWorkload {
                child,
                endpoint: endpoint.clone(),
            },
        );
        Ok(endpoint)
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
