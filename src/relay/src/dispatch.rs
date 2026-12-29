use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use mcpbroker_common::{
    config::{CommandConfig, RelayApi, RelayBackend, RelayConfig, RelayPeer, Secrets},
    model::{
        rpc::{JsonRpcRequest, JsonRpcResponse, RpcError},
        url, validate_namespace, NamespaceSeparator,
    },
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{command::Runner, transport::Workspace, upstream::Upstreams};

pub(super) struct Dispatch {
    upstreams: Upstreams,
    commands: BTreeMap<String, Runner>,
    targets: BTreeMap<String, bool>,
    separator: &'static str,
    pub(super) origins: BTreeSet<String>,
}

impl Dispatch {
    pub(super) fn new(
        config: &RelayConfig,
        workspace: &Workspace,
        secrets: &Secrets,
        separator: NamespaceSeparator,
    ) -> Result<Self> {
        let runner = |command: CommandConfig| {
            Runner::new(
                command,
                workspace.project.clone(),
                workspace.host_artifacts.clone(),
                workspace.vm_artifacts.clone(),
            )
        };
        let mut commands = BTreeMap::new();
        let mut routes = BTreeMap::new();
        let mut targets = BTreeMap::new();
        let mut origins = BTreeSet::new();
        let separator = separator.as_str();
        for name in config.backends.keys() {
            validate_namespace(name, separator)?;
        }
        for (name, backend) in &config.backends {
            let (target, delegated) = match backend {
                RelayBackend::Database(_) => continue,
                RelayBackend::Api(target) => (RelayApi::from(target), false),
                RelayBackend::Relay(peer) => (RelayApi::from(peer), false),
                RelayBackend::Command(command) => {
                    if let Some(endpoint) = &command.endpoint {
                        let target = match config.backends.get(endpoint) {
                            Some(RelayBackend::Relay(peer)) => RelayApi::from(peer),
                            Some(_) => {
                                anyhow::bail!("command endpoint must refer to a relay backend")
                            }
                            None => RelayApi::from(&RelayPeer {
                                endpoint: endpoint.clone(),
                                timeout: None,
                            }),
                        };
                        (target, true)
                    } else {
                        commands.insert(name.clone(), runner(command.clone())?);
                        continue;
                    }
                }
            };
            let endpoint = url(&target.endpoint)?;
            if endpoint.scheme() == "https" {
                origins.insert(format!(
                    "{}:{}",
                    endpoint
                        .host_str()
                        .context("backend host missing")?
                        .to_ascii_lowercase(),
                    endpoint
                        .port_or_known_default()
                        .context("backend port missing")?,
                ));
            }
            targets.insert(name.clone(), delegated);
            routes.insert(name.clone(), target);
        }
        Ok(Self {
            upstreams: Upstreams::new(&routes, secrets)?,
            commands,
            targets,
            separator,
            origins,
        })
    }

    pub(super) async fn handle(
        &self,
        request: &Result<JsonRpcRequest, RpcError>,
    ) -> Option<JsonRpcResponse> {
        let request = match request {
            Ok(request) => request,
            Err(error) => return Some(JsonRpcResponse::new(Value::Null, Err(error.clone()))),
        };
        let id = request.id.clone()?;
        let result = match request.method.as_str() {
            "tools/call" => self.call(request, &id).await,
            "tools/list" => self.list().await,
            "initialize" => {
                use mcpbroker_common::route::mcp::{LATEST_PROTOCOL, SUPPORTED_PROTOCOLS};
                let version = request.params["protocolVersion"]
                    .as_str()
                    .filter(|version| SUPPORTED_PROTOCOLS.contains(version))
                    .unwrap_or(LATEST_PROTOCOL);
                Ok(
                    json!({"protocolVersion":version,"serverInfo":{"name":"mcpbroker-relay","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{}}}),
                )
            }
            "ping" => Ok(json!({})),
            _ => Err(RpcError::new(-32601, "method not found")),
        };
        Some(JsonRpcResponse::new(id, result))
    }

    async fn call(&self, request: &JsonRpcRequest, id: &Value) -> Result<Value, RpcError> {
        let name = request.params["name"]
            .as_str()
            .context("tools/call requires params.name")
            .map_err(|error| RpcError::new(-32602, error.to_string()))?;
        let Some((namespace, tool)) = name.split_once(self.separator) else {
            return Err(RpcError::new(-32602, "expected a namespaced tool name"));
        };
        if validate_namespace(namespace, self.separator).is_err() || tool.is_empty() {
            return Err(RpcError::new(-32602, "invalid namespaced tool"));
        }
        if let Some(command) = self.commands.get(namespace) {
            let result = command.run(&request.params["arguments"], id).await?;
            return Ok(json!({"content": [], "structuredContent": result}));
        }
        let delegated = self
            .targets
            .get(namespace)
            .ok_or_else(|| RpcError::new(-32602, "unknown backend namespace"))?;
        let mut outbound = request.clone();
        outbound.params["name"] = json!(if *delegated { name } else { tool });
        self.upstreams.call(namespace, outbound).await
    }

    async fn list(&self) -> Result<Value, RpcError> {
        let mut tools = Vec::new();
        for name in self.targets.keys() {
            let mut cursor = Value::Null;
            let mut seen = BTreeSet::new();
            loop {
                let id = Some(json!(Uuid::new_v4()));
                let params = if cursor.is_null() {
                    Value::Null
                } else {
                    json!({"cursor":cursor})
                };
                let result = self
                    .upstreams
                    .call(name, JsonRpcRequest::new(id, "tools/list", params))
                    .await?;
                let page = result["tools"]
                    .as_array()
                    .ok_or_else(|| RpcError::new(-32000, "invalid backend tool list"))?;
                for mut tool in page.iter().cloned() {
                    let tool_name = tool["name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .ok_or_else(|| RpcError::new(-32000, "invalid backend tool name"))?;
                    tool["name"] = json!(format!("{name}{}{tool_name}", self.separator));
                    tools.push(tool);
                }
                cursor = result["nextCursor"].clone();
                if cursor.is_null() || cursor.as_str() == Some("") {
                    break;
                }
                if !seen.insert(cursor.to_string()) || seen.len() >= 128 {
                    return Err(RpcError::new(
                        -32000,
                        "invalid backend tool list pagination",
                    ));
                }
            }
        }
        Ok(json!({"tools":tools}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relay_requires_a_namespace_in_the_tool_name() {
        let project = std::env::temp_dir();
        let dispatch = Dispatch::new(
            &RelayConfig::default(),
            &Workspace {
                host_artifacts: project.join("artifacts"),
                vm_artifacts: project.join("artifacts"),
                project,
            },
            &Secrets::default(),
            NamespaceSeparator::Double,
        )
        .unwrap();

        let request = JsonRpcRequest::tool_call(json!(1), "read".into(), json!({}));
        let error = dispatch
            .handle(&Ok(request))
            .await
            .unwrap()
            .into_result()
            .unwrap_err();
        assert_eq!(error.code, -32602);
        assert_eq!(error.message, "expected a namespaced tool name");

        let request = JsonRpcRequest::tool_call(json!(2), "unconfigured__read".into(), json!({}));
        let error = dispatch
            .handle(&Ok(request))
            .await
            .unwrap()
            .into_result()
            .unwrap_err();
        assert_eq!(error.code, -32602);
        assert_eq!(error.message, "unknown backend namespace");
    }
}
