use anyhow::{ensure, Context, Result};
use mcp_broker_common::{
    auth::oidc::Identity,
    model::{NativeTool, Tool},
};
use serde_json::{Map, Value};

use crate::{input::InputSchemas, upstream::HttpClient};

use super::request::bind_request;

pub(crate) struct NativeTools {
    tools: Vec<NativeTool>,
    schemas: InputSchemas,
}

impl NativeTools {
    pub(crate) fn new(tools: Vec<NativeTool>) -> Result<Self> {
        let schemas = InputSchemas::new(tools.iter().map(|tool| (&tool.tool, false)))?;
        Ok(Self { tools, schemas })
    }

    pub(crate) fn exposed(&self) -> impl Iterator<Item = &Tool> {
        self.tools
            .iter()
            .filter(|tool| tool.exposed)
            .map(|tool| &tool.tool)
    }

    pub(crate) fn find_exposed(&self, name: &str) -> Option<&NativeTool> {
        self.tools
            .iter()
            .find(|tool| tool.exposed && tool.tool.name == name)
    }

    pub(crate) async fn call(
        &self,
        http: &HttpClient,
        name: &str,
        arguments: Map<String, Value>,
        identity: &Identity,
    ) -> Result<String> {
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.tool.name == name)
            .with_context(|| format!("unknown native tool {name}"))?;
        self.execute(http, tool, arguments, identity).await
    }

    pub(crate) async fn execute(
        &self,
        http: &HttpClient,
        tool: &NativeTool,
        arguments: Map<String, Value>,
        identity: &Identity,
    ) -> Result<String> {
        let arguments = self.schemas.arguments(&tool.tool, arguments)?;
        let request = bind_request(tool, &arguments)?;
        let reply = http.call(&tool.upstream, request, identity).await?;
        let body = String::from_utf8_lossy(&reply.body).into_owned();
        ensure!(
            (200..300).contains(&reply.status),
            "upstream error: status {}, body: {body}",
            reply.status
        );
        Ok(body)
    }
}
