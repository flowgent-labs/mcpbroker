use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    config::{BrokerConfig, CommandConfig, HttpRoleConfig},
    model::{
        command::decode_command_stdin, permissions::Permissions, relay_tool_name,
        rpc::JsonRpcRequest, url, BackendKind, ManifestSpec, NamespaceSeparator, StepSpec,
    },
    route::mcp::read_reply,
};
use mcpbroker_relay::{authorize_remote, LocalCommand};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    artifact::Artifacts,
    upstream::{Credentials, Tunnel},
};

use super::context::{parse_response, Scope};

pub(crate) struct CommandClient {
    backends: BTreeMap<String, CommandBackend>,
    max_bytes: usize,
    artifacts: Option<Arc<Artifacts>>,
    separator: NamespaceSeparator,
}

enum CommandBackend {
    Local(LocalCommand),
    Relay {
        endpoint: reqwest::Url,
        client: reqwest::Client,
        tunnel: Option<Tunnel>,
        permissions: Option<Permissions>,
        file_max_bytes: Option<usize>,
        via: Vec<String>,
        credentials: Credentials,
        timeout: Option<Duration>,
    },
}

impl CommandClient {
    pub(crate) fn new(
        spec: &ManifestSpec,
        http: &HttpRoleConfig,
        config: &BrokerConfig,
        secrets: &mcpbroker_common::config::Secrets,
        separator: NamespaceSeparator,
        artifacts: Option<Arc<Artifacts>>,
    ) -> Result<Self> {
        let backends = spec
            .backends
            .iter()
            .filter(|backend| backend.kind == BackendKind::Command)
            .map(|backend| {
                let name = &backend.name;
                let timeout = backend
                    .timeout
                    .as_deref()
                    .map(humantime::parse_duration)
                    .transpose()?;
                let permissions = backend.permissions.clone().map(Into::into);
                let command_backend = if let Some((_, relay)) = spec.tunnel_relay(backend)? {
                    let connect = relay.uses_connect();
                    let target = if connect { backend } else { relay };
                    let builder =
                        reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
                    let (endpoint, builder) = if connect {
                        let builder = match &target.tls {
                            Some(tls) => tls.configure_with_secrets(builder, secrets)?,
                            None => builder,
                        };
                        (url(&target.endpoint)?, builder)
                    } else {
                        let builder = relay.relay_tunnel()?.file_client(builder, secrets)?;
                        let upstream = relay.relay_upstream()?;
                        (url(&upstream.endpoint)?, builder)
                    };
                    CommandBackend::Relay {
                        endpoint,
                        client: builder.build()?,
                        tunnel: connect
                            .then(|| Tunnel::new(relay, backend, secrets))
                            .transpose()?,
                        credentials: Credentials::with_secrets(
                            target.http_auth().cloned().unwrap_or_default(),
                            secrets,
                        ),
                        permissions: permissions.map(Permissions::new).transpose()?,
                        file_max_bytes: backend.file_max_bytes,
                        via: backend.via.clone(),
                        timeout,
                    }
                } else {
                    ensure!(
                        config.allow_local_commands,
                        "local command backends are disabled"
                    );
                    let mut settings = CommandConfig {
                        permissions: Some(
                            permissions.context("local command requires permissions")?,
                        ),
                        ..Default::default()
                    };
                    if let Some(timeout) = timeout {
                        settings.timeout = timeout;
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
                };
                Ok((name.clone(), command_backend))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            backends,
            max_bytes: http.response_max_message_bytes,
            artifacts,
            separator,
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
            .get(&spec.backend_ref)
            .context("unknown command backend")?;
        let invoke = spec.invoke.as_ref().context("missing command invocation")?;
        let shell = if invoke.shell.is_empty() {
            "bash"
        } else {
            &invoke.shell
        };
        let mut args = scope.render(&invoke.args)?;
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
            "shell":shell, "command":invoke.command, "args":args, "env":scope.render(&json!(invoke.env))?, "output":output
        });
        if !input.is_empty() {
            params["stdin_base64"] = json!(input);
        }
        let expected_output = params["output"].clone();
        let timeout = spec.timeout()?.unwrap_or(Duration::from_secs(60));
        let mut result = match backend {
            CommandBackend::Local(local) => tokio::time::timeout(timeout, local.execute(params))
                .await?
                .map_err(command_error)?,
            CommandBackend::Relay {
                endpoint,
                client,
                tunnel,
                credentials,
                permissions,
                file_max_bytes,
                via,
                timeout: limit,
            } => {
                if let Some(permissions) = permissions {
                    authorize_remote(permissions, &params, &std::env::current_dir()?)
                        .map_err(command_error)?;
                }
                if let Some(limit) = file_max_bytes {
                    ensure!(
                        params["output"].is_null() || params["output"].is_object(),
                        "command output must be an object"
                    );
                    let requested = params["output"]["max_bytes"].as_u64().unwrap_or_default();
                    ensure!(
                        requested <= *limit as u64,
                        "command output exceeds backend file_max_bytes"
                    );
                }
                let via = if spec.via.is_empty() { via } else { &spec.via };
                let name = relay_tool_name(self.separator, via, &spec.backend_ref, tool_name);
                let request = JsonRpcRequest::tool_call(json!(Uuid::new_v4()), name, params);
                let timeout = limit.map_or(timeout, |limit| limit.min(timeout));
                let tunnel = match tunnel {
                    Some(tunnel) => Some(tunnel.client().await?),
                    None => None,
                };
                let result = self
                    .execute_rpc(
                        tunnel.as_ref().unwrap_or(client),
                        endpoint,
                        credentials,
                        &request,
                        timeout,
                    )
                    .await?
                    .get_mut("structuredContent")
                    .map(Value::take)
                    .filter(Value::is_object)
                    .context("relay returned no command result")?;
                if let Some(limit) = file_max_bytes.filter(|_| result["artifact"].is_object()) {
                    ensure!(
                        result["artifact"]["size_bytes"]
                            .as_u64()
                            .is_some_and(|size| size <= limit as u64),
                        "relay artifact exceeds backend file_max_bytes or has no size"
                    );
                }
                result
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
            .headers(mcpbroker_common::apm::trace::headers())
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use mcpbroker_common::{
        config::ArtifactConfig,
        model::{CommandInvoke, Manifest},
    };

    #[tokio::test]
    async fn local_commands_execute_and_remote_permissions_are_checked_before_sending() {
        let manifest = Manifest::parse(
            r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: command-test}
spec:
  backends:
    tlss:
      - name: relay-bridge
        mode: NONE
    services:
      - name: relay-bridge
        kind: relay
        tunnel: {type: FILE}
        tlsRef: relay-bridge
      - name: command-local
        kind: command
        tunnelRef: local
        permissions:
          allow: ['Bash(echo *)']
          deny: ['Bash(echo blocked)']
      - name: command-remote
        kind: command
        tunnelRef: relay-bridge
        permissions:
          prefixEnvs: []
          allow: ['Bash(echo *)']
          deny: ['Bash(echo blocked)']
"#,
        )
        .unwrap();
        let work = tempfile::tempdir().unwrap();
        let config = BrokerConfig {
            artifacts: Some(ArtifactConfig {
                directory: work.path().into(),
                secret_ref: "FIXTURE_KEY".into(),
                ttl: Duration::from_secs(30),
                max_bytes: 4096,
            }),
            ..Default::default()
        };
        let client = CommandClient::new(
            &manifest.spec,
            &HttpRoleConfig::default(),
            &config,
            &mcpbroker_common::config::Secrets::default(),
            NamespaceSeparator::Double,
            None,
        )
        .unwrap();
        let scope = Scope {
            input: &Value::Null,
            outputs: BTreeMap::new(),
            item: None,
            request_id: "fixture",
            mcp_request_id: "fixture",
            timestamp: "",
        };
        let mut step = StepSpec {
            backend_ref: "command-local".into(),
            invoke: Some(CommandInvoke {
                shell: String::new(),
                command: "echo".into(),
                args: json!(["approved"]),
                env: BTreeMap::new(),
            }),
            ..Default::default()
        };
        let result = client.call(&step, &scope, "fixture").await.unwrap();
        assert_eq!(result["exit_code"], 0);
        assert_eq!(result["stdout"], "approved\n");
        step.parse = "json".into();
        step.invoke.as_mut().unwrap().args = json!([r#"{"approved":true}"#]);
        let result = client.call(&step, &scope, "fixture").await.unwrap();
        assert_eq!(result["stdout"], json!({"approved": true}));

        step.output_mode = "file".into();
        let result = client.call(&step, &scope, "fixture").await.unwrap();
        assert_eq!(result["exit_code"], 0);
        let path = result["artifact"]["host_path"].as_str().unwrap();
        assert!(std::fs::read_to_string(path)
            .unwrap()
            .contains(r#"{"approved":true}"#));
        step.output_mode.clear();

        step.invoke.as_mut().unwrap().args = json!(["blocked"]);
        for backend in ["command-local", "command-remote"] {
            step.backend_ref = backend.into();
            let error = client.call(&step, &scope, "fixture").await.unwrap_err();
            assert!(error.to_string().contains("denied by permissions"));
        }
        step.invoke.as_mut().unwrap().args = json!(["approved"]);
        step.invoke
            .as_mut()
            .unwrap()
            .env
            .insert("UNAPPROVED".into(), json!("fixture"));
        let error = client.call(&step, &scope, "fixture").await.unwrap_err();
        assert!(error
            .to_string()
            .contains("environment variable is not approved"));
    }
}
