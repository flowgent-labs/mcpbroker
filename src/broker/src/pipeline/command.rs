use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    config::{BrokerConfig, CommandConfig, CommandPermissions, HttpRoleConfig, ServerMode},
    model::{
        command::decode_command_stdin, relay_tool_name, rpc::JsonRpcRequest, url, BackendKind,
        ManifestSpec, StepSpec,
    },
    route::mcp::read_reply,
};
use mcpbroker_relay::LocalCommand;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    artifact::Artifacts,
    upstream::{connect_client, Credentials},
};

use super::context::{parse_response, Scope};

pub(crate) struct CommandClient {
    client: reqwest::Client,
    backends: BTreeMap<String, CommandBackend>,
    max_bytes: usize,
    artifacts: Option<Arc<Artifacts>>,
}

enum CommandBackend {
    Local(LocalCommand),
    Relay {
        endpoint: reqwest::Url,
        tunnel: Option<reqwest::Client>,
        credentials: Credentials,
        timeout: Option<Duration>,
    },
}

impl CommandClient {
    pub(crate) fn new(
        spec: &ManifestSpec,
        http: &HttpRoleConfig,
        config: &BrokerConfig,
        artifacts: Option<Arc<Artifacts>>,
    ) -> Result<Self> {
        let backends = spec
            .backends
            .iter()
            .filter(|(_, backend)| backend.kind == BackendKind::Command)
            .map(|(name, backend)| {
                let command_backend = if backend.endpoint.is_empty() {
                    ensure!(
                        config.settings.mode == ServerMode::Local,
                        "local command backends require local mode"
                    );
                    let executables = backend
                        .allow_executables
                        .as_ref()
                        .context("local command requires allow_executables")?;
                    let mut permissions = CommandPermissions::for_executables(executables);
                    permissions.prefix_envs = Some(backend.prefix_envs.clone().unwrap_or_default());
                    let mut settings = CommandConfig {
                        allow_executables: Some(executables.clone()),
                        permissions: Some(permissions),
                        ..Default::default()
                    };
                    if let Some(timeout) = &backend.timeout {
                        settings.timeout = humantime::parse_duration(timeout)?;
                    }
                    if let Some(bytes) = backend.file_max_bytes {
                        settings.file_max_bytes = bytes;
                    }
                    let root = std::env::current_dir()?;
                    let directory = config
                        .artifacts
                        .as_ref()
                        .map(|cfg| cfg.directory.clone())
                        .unwrap_or_else(|| root.join(".cache/artifacts"));
                    CommandBackend::Local(LocalCommand::new(settings, root, directory)?)
                } else {
                    let timeout = backend
                        .timeout
                        .as_deref()
                        .map(humantime::parse_duration)
                        .transpose()?;
                    let upstream = spec.resolve_command_backend(name)?;
                    CommandBackend::Relay {
                        endpoint: url(&upstream.endpoint)?,
                        tunnel: backend
                            .relay
                            .as_ref()
                            .map(|name| {
                                let peer = spec
                                    .backends
                                    .get(name)
                                    .context("unknown command CONNECT relay")?;
                                connect_client(&peer.endpoint)
                            })
                            .transpose()?,
                        credentials: Credentials::new(upstream.auth),
                        timeout,
                    }
                };
                Ok((name.clone(), command_backend))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            backends,
            max_bytes: http.response_max_message_bytes,
            artifacts,
        })
    }

    pub(super) async fn call(
        &self,
        spec: &StepSpec,
        scope: &Scope<'_>,
        tool_name: &str,
    ) -> Result<Value> {
        let backend = self
            .backends
            .get(&spec.backend)
            .context("unknown command backend")?;
        let shell = if spec.shell.is_empty() {
            "bash"
        } else {
            &spec.shell
        };
        let mut args = scope.render(&spec.args)?;
        if args.is_null() {
            args = json!([]);
        }
        let mut output = if spec.output_mode.is_empty() {
            scope.render(&spec.output)?
        } else {
            json!({"mode": spec.output_mode})
        };
        if output.is_object() {
            // Local artifact hints from MCPFather are handled by the shared relay workspace.
            if let Some(object) = output.as_object_mut() {
                object.remove("workdir");
                object.remove("filename");
            }
        }
        let input = scope.stdin(&spec.stdin_base64)?;
        decode_command_stdin(&input)?;
        let mut params = json!({
            "shell":shell, "command":spec.command, "args":args, "env":scope.render(&json!(spec.env))?, "output":output
        });
        if !input.is_empty() {
            params["stdin_base64"] = json!(input);
        }
        let expected_output = params["output"].clone();
        let timeout = spec
            .timeout
            .as_deref()
            .map(humantime::parse_duration)
            .transpose()?
            .unwrap_or(Duration::from_secs(60));
        let mut result = match backend {
            CommandBackend::Local(local) => tokio::time::timeout(timeout, local.execute(params))
                .await?
                .map_err(command_error)?,
            CommandBackend::Relay {
                endpoint,
                tunnel,
                credentials,
                timeout: limit,
            } => {
                let name = relay_tool_name(&spec.via, &spec.backend, tool_name);
                let request = JsonRpcRequest::tool_call(json!(Uuid::new_v4()), name, params);
                let timeout = limit.map_or(timeout, |limit| limit.min(timeout));
                self.execute_rpc(
                    tunnel.as_ref().unwrap_or(&self.client),
                    endpoint,
                    credentials,
                    &request,
                    timeout,
                )
                .await?
                .get_mut("structuredContent")
                .map(Value::take)
                .filter(Value::is_object)
                .context("relay returned no command result")?
            }
        };
        let output = &expected_output;
        if output["stream"] == "stdout" {
            ensure!(
                result["exit_code"].as_i64() == Some(0),
                "command failed; no download was published"
            );
            ensure!(
                result["artifact"]["truncated"] != true,
                "command output exceeded the download size limit"
            );
            ensure!(
                result["artifact"]["stream"] == "stdout",
                "relay did not confirm stdout-only file output; update Relay Server"
            );
        }
        if output["mode"] == "file" && result["exit_code"] == 0 {
            if let (Some(store), Some(artifact)) = (&self.artifacts, result.get_mut("artifact")) {
                if artifact["truncated"] != true {
                    let limit = output["max_bytes"].as_u64().filter(|&bytes| bytes > 0);
                    store.sign(artifact, limit).await?;
                }
            }
        }
        if spec.parse == "json" {
            if let Some(stdout) = result.get("stdout").and_then(Value::as_str) {
                result["stdout"] = parse_response(stdout.as_bytes(), "")?;
            }
        }
        Ok(result)
    }

    async fn execute_rpc(
        &self,
        client: &reqwest::Client,
        endpoint: &reqwest::Url,
        credentials: &Credentials,
        request: &JsonRpcRequest,
        timeout: Duration,
    ) -> Result<Value> {
        let response = client
            .post(endpoint.clone())
            .timeout(timeout)
            .headers(credentials.headers(client).await?)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(request)
            .send()
            .await?;
        let reply = read_reply(response, request.id.as_ref(), self.max_bytes)
            .await?
            .context("missing relay response")?;
        reply.into_result().map_err(command_error)
    }
}

fn command_error(error: mcpbroker_common::model::rpc::RpcError) -> anyhow::Error {
    match error.data {
        Some(data) => anyhow::anyhow!("{}: {data}", error.message),
        None => anyhow::anyhow!("{}", error.message),
    }
}
