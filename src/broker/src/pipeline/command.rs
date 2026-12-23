use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use mcp_broker_common::{
    config::{BrokerConfig, CommandConfig, CommandPermissions, HttpRoleConfig, ServerMode},
    model::{
        command::decode_command_stdin,
        relay_tool_name,
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse},
        url, BackendKind, ManifestSpec, StepSpec, Upstream,
    },
    route::response::collect_http,
};
use mcp_broker_relay::LocalCommand;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::artifact::Artifacts;

use super::context::{parse_response, Scope};

pub(crate) struct CommandClient {
    client: reqwest::Client,
    backends: BTreeMap<String, CommandBackend>,
    max_bytes: usize,
    artifacts: Option<Arc<Artifacts>>,
}

enum CommandBackend {
    Local(LocalCommand),
    Relay(Upstream, Option<Duration>),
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
                    CommandBackend::Relay(spec.resolve_command_backend(name)?, timeout)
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
            CommandBackend::Relay(relay, limit) => {
                let name = relay_tool_name(&spec.via, &spec.backend, tool_name);
                let request = JsonRpcRequest::tool_call(json!(Uuid::new_v4()), name, params);
                let timeout = limit.map_or(timeout, |limit| limit.min(timeout));
                self.execute_rpc(relay, &request, timeout)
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
        upstream: &Upstream,
        request: &JsonRpcRequest,
        timeout: Duration,
    ) -> Result<Value> {
        let mut client = self
            .client
            .post(url(&upstream.endpoint)?)
            .timeout(timeout)
            .json(request);
        let auth = &upstream.auth;
        if let Some(env) = auth
            .env
            .as_deref()
            .or(auth.static_auth.web_token_env.as_deref())
        {
            let value = std::env::var(env).context("read relay backend credential")?;
            let name = auth.header.as_deref().unwrap_or("authorization");
            if name.eq_ignore_ascii_case("authorization") && !value.starts_with("Bearer ") {
                client = client.bearer_auth(value);
            } else {
                client = client.header(name, value);
            }
        }
        let response = client.send().await?;
        let status = response.status();
        let reply: JsonRpcResponse =
            serde_json::from_slice(&collect_http(response, self.max_bytes).await?)
                .with_context(|| format!("invalid relay response ({status})"))?;
        ensure!(
            reply.jsonrpc == "2.0" && id_key(&reply.id) == request.id.as_ref().and_then(id_key),
            "relay response ID mismatch"
        );
        reply.into_result().map_err(command_error)
    }
}

fn command_error(error: mcp_broker_common::model::rpc::RpcError) -> anyhow::Error {
    match error.data {
        Some(data) => anyhow::anyhow!("{}: {data}", error.message),
        None => anyhow::anyhow!("{}", error.message),
    }
}
