use std::sync::Arc;

use anyhow::{ensure, Result};
use mcpbroker_common::{
    apm::metrics::Metrics,
    auth::oidc::Identity,
    config::{BrokerConfig, HttpRoleConfig, Secrets},
    model::{
        rpc::{JsonRpcRequest, RpcError},
        Manifest, NamespaceSeparator, Tool, VirtualTool,
    },
    utils::json::string,
};
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;
use tracing::Instrument as _;

use crate::{
    artifact::Artifacts,
    input::InputSchemas,
    native::NativeTools,
    pipeline::{Caller, CommandClient, DatabaseClient, DatabaseError, Executor},
    tfs::Tfs,
    upstream::HttpClient,
};

pub(crate) struct ToolService {
    name: String,
    native: NativeTools,
    virtual_tools: Vec<VirtualTool>,
    virtual_schemas: InputSchemas,
    http: HttpClient,
    command: CommandClient,
    database: DatabaseClient,
    jq_workers: Arc<Semaphore>,
}

impl ToolService {
    pub(crate) fn new(
        manifest: Manifest,
        http: &HttpRoleConfig,
        config: &BrokerConfig,
        secrets: &Secrets,
        separator: NamespaceSeparator,
        artifacts: Option<Arc<Artifacts>>,
        tfs: Option<Arc<Tfs>>,
        metrics: Arc<Metrics>,
    ) -> Result<Self> {
        let mut spec = manifest.spec;
        for tool in &mut spec.virtual_tools {
            if tool.enabled && tool.contains_mcp_call() {
                ensure!(
                    tool.tool.input_schema["type"] == "object",
                    "MCP call input_schema must declare type: object"
                );
                tool.tool.input_schema["additionalProperties"] = json!(false);
            }
        }
        let http_client = HttpClient::new(&spec, http, config, secrets, separator, metrics)?;
        let database = DatabaseClient::new(&spec, http, secrets)?;
        let command = CommandClient::new(&spec, http, config, secrets, separator, artifacts)?;
        let separator = separator.as_str();
        for tool in &mut spec.virtual_tools {
            if let Some(namespace) = &tool.namespace {
                tool.tool.name = format!("{namespace}{separator}{}", tool.tool.name);
            }
        }
        let native = NativeTools::new(spec.native_tools, tfs)?;
        let virtual_schemas = InputSchemas::new(
            spec.virtual_tools
                .iter()
                .map(|tool| (&tool.tool, tool.contains_mcp_call())),
        )?;
        Ok(Self {
            name: manifest.metadata.name,
            native,
            virtual_tools: spec.virtual_tools,
            virtual_schemas,
            http: http_client,
            command,
            database,
            jq_workers: Arc::new(Semaphore::new(http.max_in_flight_requests.min(16))),
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn exposed(&self) -> impl Iterator<Item = &Tool> {
        self.native.exposed().chain(
            self.virtual_tools
                .iter()
                .filter(|tool| tool.enabled)
                .map(|tool| &tool.tool),
        )
    }

    pub(crate) async fn call(
        &self,
        request: &JsonRpcRequest,
        identity: Identity,
        session_id: Option<reqwest::header::HeaderValue>,
    ) -> std::result::Result<Value, RpcError> {
        let name = request.params["name"]
            .as_str()
            .ok_or_else(|| RpcError::new(-32602, "tool name is required"))?;
        let arguments = match request.params.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            _ => return Err(RpcError::new(-32602, "arguments must be an object")),
        };
        let result = if let Some(native) = self.native.find_exposed(name) {
            self.native
                .execute(
                    &self.http,
                    native,
                    arguments,
                    &identity,
                    session_id.as_ref(),
                )
                .instrument(tracing::info_span!("mcp.native_tool", mcp.tool = name))
                .await
        } else if let Some(tool) = self
            .virtual_tools
            .iter()
            .find(|tool| tool.enabled && tool.tool.name == name)
        {
            let input = Value::Object(
                self.virtual_schemas
                    .arguments(&tool.tool, arguments)
                    .map_err(|error| RpcError::new(-32602, error.to_string()))?,
            );
            let caller = Caller {
                identity,
                session_id,
                tool_name: tool.tool.name.clone(),
                request_id: request.id.as_ref().map(string).unwrap_or_default(),
                meta: request.params["_meta"].as_object().cloned(),
            };
            Executor::new(
                &self.native,
                &self.http,
                &self.command,
                &self.database,
                &self.jq_workers,
            )
            .run(&tool.pipeline, &input, &caller)
            .instrument(tracing::info_span!("mcp.virtual_tool", mcp.tool = name))
            .await
        } else {
            return Err(RpcError::new(-32602, format!("unknown tool {name}")));
        };
        match result {
            Ok(text) => Ok(json!({"content":[{"type":"text","text":text}]})),
            Err(error) => {
                let mut result =
                    json!({"isError":true,"content":[{"type":"text","text":format!("{error:#}")}]});
                if let Some(cause) = error.downcast_ref::<DatabaseError>() {
                    result["structuredContent"] = json!({"error":{
                        "code": cause.code(), "message": cause.to_string()
                    }});
                }
                Ok(result)
            }
        }
    }
}
