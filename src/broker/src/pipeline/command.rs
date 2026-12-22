use std::time::Duration;

use anyhow::{ensure, Context, Result};
use mcp_broker_common::{
    model::{
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse},
        url, StepSpec,
    },
    route::response::collect_http,
};
use serde_json::{json, Value};
use uuid::Uuid;

use super::context::{parse_response, Scope};

pub(crate) struct CommandClient {
    client: reqwest::Client,
    endpoint: Option<reqwest::Url>,
    max_bytes: usize,
}

impl CommandClient {
    pub(crate) fn new(endpoint: Option<&str>, max_bytes: usize) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            endpoint: endpoint.map(url).transpose()?,
            max_bytes,
        })
    }

    pub(super) async fn call(&self, spec: &StepSpec, scope: &Scope<'_>) -> Result<Value> {
        let relay = self
            .endpoint
            .as_ref()
            .context("command relay is unavailable")?;
        let shell = if spec.shell.is_empty() {
            "bash"
        } else {
            &spec.shell
        };
        let mut args = scope.render(&spec.args)?;
        if args.is_null() {
            args = json!([]);
        }
        let mut output = scope.render(&spec.output)?;
        if output.is_object() {
            // Local artifact hints from MCPFather are handled by the shared relay workspace.
            if let Some(object) = output.as_object_mut() {
                object.remove("workdir");
                object.remove("filename");
            }
        }
        let request = JsonRpcRequest::new(
            Some(json!(Uuid::new_v4())),
            "vtools/cmd/exec",
            json!({
                "shell":shell, "command":spec.command, "args":args, "env":scope.render(&json!(spec.env))?, "output":output
            }),
        );
        let timeout = spec
            .timeout
            .as_deref()
            .map(humantime::parse_duration)
            .transpose()?
            .unwrap_or(Duration::from_secs(60));
        let response = self
            .client
            .post(relay.clone())
            .timeout(timeout)
            .json(&request)
            .send()
            .await?;
        let status = response.status();
        let reply: JsonRpcResponse =
            serde_json::from_slice(&collect_http(response, self.max_bytes).await?)
                .with_context(|| format!("invalid relay response ({status})"))?;
        ensure!(
            reply.jsonrpc == "2.0" && id_key(&reply.id) == request.id.as_ref().and_then(id_key),
            "relay response ID mismatch"
        );
        let result = reply.into_result().map_err(|error| match error.data {
            Some(data) => anyhow::anyhow!("{}: {data}", error.message),
            None => anyhow::anyhow!("{}", error.message),
        })?;
        if spec.parse == "json" {
            if let Some(stdout) = result.get("stdout").and_then(Value::as_str) {
                let mut result = result.clone();
                result["stdout"] = parse_response(stdout.as_bytes(), "json")?;
                return Ok(result);
            }
        }
        Ok(result)
    }
}
