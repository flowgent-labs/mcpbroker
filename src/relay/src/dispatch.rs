use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use mcpbroker_common::{
    config::{
        CommandConfig, DatabaseBackend, RelayApi, RelayBackend, RelayConfig, RelayPeer, Secrets,
    },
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
    targets: BTreeMap<String, StaticRoute>,
    separator: &'static str,
    pub(super) origins: BTreeSet<String>,
    pub(super) database_origins: BTreeMap<String, String>,
    database_targets: BTreeMap<String, (String, u16)>,
    pub(super) allow_dynamic: bool,
}

enum StaticRoute {
    Api,
    Relay,
    DelegatedCommand,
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
        let mut database_origins = BTreeMap::new();
        let mut database_targets = BTreeMap::new();
        let separator = separator.as_str();
        let services = &config.backends.static_services;
        for name in services.keys() {
            validate_namespace(name, separator)?;
        }
        for (name, backend) in services {
            let (target, route) = match backend {
                RelayBackend::Database(target) => {
                    let (host, port) = target.authority()?;
                    database_targets.insert(name.clone(), (host.clone(), port));
                    let host = host.to_ascii_lowercase();
                    let authority = if host.contains(':') {
                        format!("[{host}]:{port}")
                    } else {
                        format!("{host}:{port}")
                    };
                    database_origins.insert(authority, name.clone());
                    continue;
                }
                RelayBackend::Api(target) => (RelayApi::from(target), StaticRoute::Api),
                RelayBackend::Relay(peer) => (RelayApi::from(peer), StaticRoute::Relay),
                RelayBackend::Command(command) => {
                    if let Some(endpoint) = &command.endpoint {
                        let target = match services.get(endpoint) {
                            Some(RelayBackend::Relay(peer)) => RelayApi::from(peer),
                            Some(_) => {
                                anyhow::bail!("command endpoint must refer to a relay backend")
                            }
                            None => RelayApi::from(&RelayPeer {
                                endpoint: endpoint.clone(),
                                timeout: None,
                            }),
                        };
                        (target, StaticRoute::DelegatedCommand)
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
            targets.insert(name.clone(), route);
            routes.insert(name.clone(), target);
        }
        Ok(Self {
            upstreams: Upstreams::new(&routes, secrets)?,
            commands,
            targets,
            separator,
            origins,
            database_origins,
            database_targets,
            allow_dynamic: config.backends.allow_dynamic_service_routing,
        })
    }

    pub(super) fn tcp_target(&self, name: &str, endpoint: &str) -> Result<(String, u16), RpcError> {
        validate_namespace(name, self.separator)
            .map_err(|_| RpcError::new(-32602, "invalid TCP backend name"))?;
        let proposed = (DatabaseBackend {
            endpoint: endpoint.into(),
        })
        .authority()
        .map_err(|_| RpcError::new(-32602, "invalid TCP endpoint"))?;
        if let Some((host, port)) = self.database_targets.get(name) {
            if host.eq_ignore_ascii_case(&proposed.0) && *port == proposed.1 {
                return Ok((host.clone(), *port));
            }
            return Err(RpcError::new(
                -32602,
                "TCP endpoint does not match the configured backend",
            ));
        }
        if self.allow_dynamic
            && !self.targets.contains_key(name)
            && !self.commands.contains_key(name)
        {
            return Ok(proposed);
        }
        Err(RpcError::new(-32602, "unknown TCP backend"))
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
        let mut outbound = request.clone();
        let endpoint = outbound
            .take_relay_endpoint()?
            .map(|value| {
                url(&value).map_err(|_| RpcError::new(-32602, "invalid dynamic service endpoint"))
            })
            .transpose()?;
        if let Some(command) = self.commands.get(namespace) {
            if endpoint.is_some() {
                return Err(RpcError::new(
                    -32602,
                    "command services cannot use a request endpoint",
                ));
            }
            let result = command.run(&request.params["arguments"], id).await?;
            return Ok(json!({"content": [], "structuredContent": result}));
        }
        if let Some(route) = self.targets.get(namespace) {
            if let Some(endpoint) = endpoint {
                match route {
                    StaticRoute::Relay => outbound.set_relay_endpoint(endpoint.as_str()),
                    StaticRoute::Api => {
                        if self.upstreams.endpoint(namespace) != Some(&endpoint) {
                            return Err(RpcError::new(
                                -32602,
                                "endpoint does not match the configured service",
                            ));
                        }
                    }
                    StaticRoute::DelegatedCommand => {
                        return Err(RpcError::new(
                            -32602,
                            "command services cannot use a request endpoint",
                        ));
                    }
                }
            }
            outbound.params["name"] = json!(if matches!(route, StaticRoute::DelegatedCommand) {
                name
            } else {
                tool
            });
            return self.upstreams.call(namespace, outbound).await;
        }
        if self.allow_dynamic && !self.database_targets.contains_key(namespace) {
            if let Some(endpoint) = endpoint {
                outbound.params["name"] = json!(tool);
                tracing::debug!(
                    service = namespace,
                    host = endpoint.host_str(),
                    "routing dynamic MCP service"
                );
                return self
                    .upstreams
                    .call_dynamic(namespace, endpoint, outbound)
                    .await;
            }
        }
        Err(RpcError::new(-32602, "unknown backend namespace"))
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
    async fn dynamic_api_routes_are_opt_in_and_cannot_override_static_credentials() {
        use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let peer_endpoint = format!("http://{}/peer", listener.local_addr().unwrap());
        let forwarded_endpoint = endpoint.clone();
        let remote = tokio::spawn(async move {
            let route = Router::new().route("/mcp", post(|Json(body): Json<Value>| async move {
                if body["method"] == "notifications/initialized" {
                    return StatusCode::ACCEPTED.into_response();
                }
                assert!(body.get("_mcpbrokerEndpoint").is_none());
                let result = if body["method"] == "initialize" {
                    json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}})
                } else {
                    assert_eq!(body["params"]["name"], "read");
                    json!({"content":[{"type":"text","text":"dynamic"}]})
                };
                Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})).into_response()
            })).route("/peer", post(move |Json(body): Json<Value>| {
                let endpoint = forwarded_endpoint.clone();
                async move {
                    if body["method"] == "notifications/initialized" {
                        return StatusCode::ACCEPTED.into_response();
                    }
                    let result = if body["method"] == "initialize" {
                        json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},
                               "serverInfo":{"name":"peer","version":"1"}})
                    } else {
                        assert_eq!(body["params"]["name"], "fresh__read");
                        assert_eq!(body["_mcpbrokerEndpoint"], endpoint);
                        json!({"content":[{"type":"text","text":"forwarded"}]})
                    };
                    Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})).into_response()
                }
            }));
            axum::serve(listener, route).await.unwrap();
        });

        let work = tempfile::tempdir().unwrap();
        let workspace = Workspace {
            project: work.path().into(),
            host_artifacts: work.path().join("host"),
            vm_artifacts: work.path().join("vm"),
        };
        let mut config: RelayConfig = serde_json::from_value(json!({
            "backends": {"static_services":[
                {"name":"fixed","kind":"api","endpoint":"https://configured.example/mcp"},
                {"name":"peer","kind":"relay","endpoint":peer_endpoint}
            ]}
        }))
        .unwrap();
        let dispatch = |config: &RelayConfig| {
            Dispatch::new(
                config,
                &workspace,
                &Secrets::default(),
                NamespaceSeparator::Double,
            )
            .unwrap()
        };
        let call = |name: &str| {
            let mut request =
                JsonRpcRequest::tool_call(json!(5), format!("{name}__read"), json!({}));
            request.set_relay_endpoint(&endpoint);
            Ok(request)
        };
        let denied = dispatch(&config)
            .handle(&call("fresh"))
            .await
            .unwrap()
            .into_result()
            .unwrap_err();
        assert_eq!(denied.code, -32602);
        let static_relay = dispatch(&config);
        assert!(static_relay
            .tcp_target("warehouse", "tcp://localhost:5432")
            .is_err());
        let forwarded = static_relay
            .handle(&call("peer__fresh"))
            .await
            .unwrap()
            .into_result()
            .unwrap();
        assert_eq!(forwarded["content"][0]["text"], "forwarded");
        config.backends.allow_dynamic_service_routing = true;
        let dispatcher = dispatch(&config);
        let answer = dispatcher
            .handle(&call("fresh"))
            .await
            .unwrap()
            .into_result()
            .unwrap();
        assert_eq!(answer["content"][0]["text"], "dynamic");
        let mismatch = dispatcher
            .handle(&call("fixed"))
            .await
            .unwrap()
            .into_result()
            .unwrap_err();
        assert_eq!(mismatch.code, -32602);
        assert!(mismatch.message.contains("configured service"));
        assert!(dispatcher
            .tcp_target("fixed", "tcp://localhost:5432")
            .is_err());
        assert_eq!(
            dispatcher
                .tcp_target("warehouse", "tcp://localhost:5432")
                .unwrap(),
            ("localhost".into(), 5432)
        );
        remote.abort();
    }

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
