use std::{
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use bollard::{
    container::{
        Config as ContainerConfig, CreateContainerOptions, RemoveContainerOptions,
        UploadToContainerOptions,
    },
    errors::Error as DockerError,
    models::{EndpointSettings, HostConfig, Mount, MountTypeEnum, PortBinding},
    Docker,
};

use mcpbroker_common::{config::Config, model::Manifest};

use super::{ready, render, timeout, workload_name, BrokerDeployer, SecretMount};

#[derive(Default)]
pub struct DockerBrokerDeployer;

#[async_trait]
impl BrokerDeployer for DockerBrokerDeployer {
    async fn running(&self, name: &str, _config: &Config) -> Result<bool> {
        match connect()?
            .inspect_container(&workload_name(name), None)
            .await
        {
            Ok(workload) => {
                check_owner(workload.config.and_then(|config| config.labels), name)?;
                Ok(workload
                    .state
                    .is_some_and(|status| status.running == Some(true)))
            }
            Err(error) if missing(&error) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    async fn start(
        &self,
        manifest: &Manifest,
        config: &Config,
        secret: Option<&SecretMount>,
    ) -> Result<String> {
        let docker = connect()?;
        let settings = &config.broker.deploy;
        let name = workload_name(&manifest.metadata.name);
        let port = format!("{}/tcp", settings.container_port);
        match docker.inspect_container(&name, None).await {
            Ok(existing) => {
                check_owner(
                    existing.config.and_then(|config| config.labels),
                    &manifest.metadata.name,
                )?;
                if existing
                    .state
                    .is_some_and(|state| state.running == Some(true))
                {
                    return endpoint(&docker, &name, config, &port).await;
                }
                remove(&docker, &name).await?;
            }
            Err(error) if missing(&error) => (),
            Err(error) => return Err(error.into()),
        }
        let mut env = Vec::new();
        for name in &settings.workload_env {
            env.push(format!(
                "{name}={}",
                std::env::var(name)
                    .with_context(|| format!("read workload environment variable {name}"))?
            ));
        }
        let network =
            settings
                .docker_network
                .as_ref()
                .map(|network| bollard::container::NetworkingConfig {
                    endpoints_config: HashMap::from([(
                        network.clone(),
                        EndpointSettings::default(),
                    )]),
                });
        let bindings = if settings.docker_publish_ip.is_empty() {
            None
        } else {
            Some(HashMap::from([(
                port.clone(),
                Some(vec![PortBinding {
                    host_ip: Some(settings.docker_publish_ip.clone()),
                    host_port: Some(String::new()),
                }]),
            )]))
        };
        let mounts = secret
            .map(|secret| {
                let source = write_credentials(config, &name, &secret.contents)?;
                Ok::<_, anyhow::Error>(vec![Mount {
                    typ: Some(MountTypeEnum::BIND),
                    source: Some(
                        source
                            .to_str()
                            .context("invalid Docker credentials path")?
                            .into(),
                    ),
                    target: Some(
                        secret
                            .path
                            .to_str()
                            .context("invalid Docker secret mount path")?
                            .into(),
                    ),
                    read_only: Some(true),
                    ..Mount::default()
                }])
            })
            .transpose()?;
        let container = ContainerConfig {
            image: Some(settings.image.clone()),
            entrypoint: Some(vec!["mcpbroker".into()]),
            cmd: Some(
                [
                    "--config",
                    "/tmp/mcpbroker-config.yaml",
                    "broker",
                    "--manifest",
                    "/tmp/mcpbroker-manifest.yaml",
                ]
                .map(str::to_owned)
                .to_vec(),
            ),
            env: Some(env),
            labels: Some(labels(&manifest.metadata.name)),
            exposed_ports: Some(HashMap::from([(port.clone(), HashMap::new())])),
            host_config: Some(HostConfig {
                port_bindings: bindings,
                mounts,
                network_mode: settings.docker_network.clone(),
                ..HostConfig::default()
            }),
            networking_config: network,
            ..ContainerConfig::default()
        };
        docker
            .create_container(
                Some(CreateContainerOptions {
                    name: &name,
                    platform: None,
                }),
                container,
            )
            .await
            .with_context(|| {
                format!(
                    "create workload with locally available image {}",
                    settings.image
                )
            })?;
        let start = async {
            let (rendered, manifest) =
                render(manifest, config, settings.container_port, false, None)?;
            let mut archive = tar::Builder::new(Vec::new());
            for (path, data) in [
                ("mcpbroker-config.yaml", rendered),
                ("mcpbroker-manifest.yaml", manifest),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o444);
                header.set_cksum();
                archive.append_data(&mut header, path, Cursor::new(data))?;
            }
            let archive = archive.into_inner()?;
            docker
                .upload_to_container(
                    &name,
                    Some(UploadToContainerOptions {
                        path: "/tmp",
                        ..Default::default()
                    }),
                    archive.into(),
                )
                .await?;
            docker.start_container::<String>(&name, None).await?;
            endpoint(&docker, &name, config, &port).await
        }
        .await;
        if start.is_err() {
            if let Err(error) = remove(&docker, &name).await {
                tracing::warn!(%error, workload = name, "remove failed Docker workload");
            }
        }
        start
    }

    async fn stop(&self, name: &str, config: &Config) -> Result<()> {
        let docker = connect()?;
        let workload = workload_name(name);
        match docker.inspect_container(&workload, None).await {
            Ok(existing) => check_owner(existing.config.and_then(|config| config.labels), name)?,
            Err(error) if missing(&error) => return remove_credentials(config, &workload),
            Err(error) => return Err(error.into()),
        }
        remove(&docker, &workload).await?;
        remove_credentials(config, &workload)
    }
}

fn credentials_path(config: &Config, workload: &str) -> PathBuf {
    config
        .broker
        .deploy
        .state_dir
        .join(workload)
        .join("secret")
        .join("credentials.env")
}

fn write_credentials(config: &Config, workload: &str, contents: &str) -> Result<PathBuf> {
    let path = credentials_path(config, workload);
    let dir = path
        .parent()
        .context("Docker credentials directory is missing")?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    mcpbroker_common::utils::fs::write_atomic(&path, contents.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))?;
    }
    Ok(path.canonicalize()?)
}

fn remove_credentials(config: &Config, workload: &str) -> Result<()> {
    match std::fs::remove_file(credentials_path(config, workload)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn connect() -> Result<Docker> {
    #[cfg(unix)]
    if std::env::var_os("DOCKER_HOST").is_none() && !Path::new("/var/run/docker.sock").exists() {
        if let Some(home) = std::env::var_os("HOME") {
            let socket = std::path::PathBuf::from(home).join(".colima/default/docker.sock");
            if socket.exists() {
                return Ok(Docker::connect_with_unix(
                    &socket.to_string_lossy(),
                    30,
                    bollard::API_DEFAULT_VERSION,
                )?);
            }
        }
    }
    Ok(Docker::connect_with_defaults()?)
}

async fn endpoint(docker: &Docker, name: &str, config: &Config, port: &str) -> Result<String> {
    let settings = &config.broker.deploy;
    let authority = if settings.docker_publish_ip.is_empty() {
        ensure!(
            settings.docker_network.is_some(),
            "Docker workload needs a network when publishing is disabled"
        );
        format!("{name}:{}", settings.container_port)
    } else {
        let info = docker.inspect_container(name, None).await?;
        let port = info
            .network_settings
            .and_then(|net| net.ports)
            .and_then(|mut ports| ports.remove(port).flatten())
            .and_then(|bindings| bindings.into_iter().next())
            .and_then(|binding| binding.host_port)
            .context("Docker did not report a published broker port")?;
        format!("{}:{port}", settings.docker_endpoint_host)
    };
    let base = format!("http://{authority}");
    ready(&base, timeout(config)).await?;
    Ok(format!("{base}/mcp"))
}

fn labels(name: &str) -> HashMap<String, String> {
    HashMap::from([
        ("app.kubernetes.io/name".into(), "mcpbroker".into()),
        ("mcpbroker/virtual-server".into(), name.into()),
    ])
}

fn check_owner(actual: Option<HashMap<String, String>>, name: &str) -> Result<()> {
    let actual = actual.unwrap_or_default();
    ensure!(
        labels(name)
            .iter()
            .all(|(key, value)| actual.get(key) == Some(value)),
        "Docker workload name is already owned by another service"
    );
    Ok(())
}

fn missing(error: &DockerError) -> bool {
    matches!(
        error,
        DockerError::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
}

async fn remove(docker: &Docker, name: &str) -> Result<()> {
    match docker
        .remove_container(
            name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await
    {
        Ok(()) => Ok(()),
        Err(error) if missing(&error) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
