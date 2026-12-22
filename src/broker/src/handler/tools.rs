use std::sync::Arc;

use anyhow::Result;
use mcp_broker_common::{
    auth::oidc::Identity,
    config::ServerConfig,
    model::{
        rpc::{JsonRpcRequest, RpcError},
        Manifest, Tool, VirtualTool,
    },
    utils::json::string,
};
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;

use crate::{
    input::InputSchemas,
    native::NativeTools,
    pipeline::{Caller, CommandClient, Executor},
    upstream::HttpClient,
};

pub(crate) struct ToolService {
    name: String,
    native: NativeTools,
    virtual_tools: Vec<VirtualTool>,
    virtual_schemas: InputSchemas,
    http: HttpClient,
    command: CommandClient,
    jq_workers: Arc<Semaphore>,
}

impl ToolService {
    pub(crate) fn new(manifest: Manifest, config: &ServerConfig) -> Result<Self> {
        let spec = manifest.spec;
        let native = NativeTools::new(spec.native_tools)?;
        let virtual_schemas = InputSchemas::new(spec.virtual_tools.iter().map(|tool| &tool.tool))?;
        Ok(Self {
            name: manifest.metadata.name,
            native,
            virtual_tools: spec.virtual_tools,
            virtual_schemas,
            http: HttpClient::new(&spec.upstream, &spec.middleware, config)?,
            command: CommandClient::new(
                spec.command_relay_endpoint.as_deref(),
                config.response.max_message_bytes,
            )?,
            jq_workers: Arc::new(Semaphore::new(
                config.performance.max_in_flight_requests.min(16),
            )),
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
                .execute(&self.http, native, arguments, &identity)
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
                request_id: request.id.as_ref().map(string).unwrap_or_default(),
            };
            Executor::new(&self.native, &self.http, &self.command, &self.jq_workers)
                .run(&tool.pipeline, &input, &caller)
                .await
        } else {
            return Err(RpcError::new(-32602, format!("unknown tool {name}")));
        };
        match result {
            Ok(text) => Ok(json!({"content":[{"type":"text","text":text}]})),
            Err(error) => {
                Ok(json!({"isError":true,"content":[{"type":"text","text":format!("{error:#}")}]}))
            }
        }
    }
}
