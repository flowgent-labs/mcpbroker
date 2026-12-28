use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    auth::oidc::Identity,
    model::{NativeTool, Tool},
};
use serde_json::{json, Map, Value};

use crate::{
    input::InputSchemas,
    tfs::Tfs,
    upstream::{binary_response, HttpClient, HttpRequest},
};

use super::request::bind_request;

pub(crate) struct NativeTools {
    tools: Vec<NativeTool>,
    schemas: InputSchemas,
    tfs: Option<Arc<Tfs>>,
}

impl NativeTools {
    pub(crate) fn new(tools: Vec<NativeTool>, tfs: Option<Arc<Tfs>>) -> Result<Self> {
        let schemas = InputSchemas::new(tools.iter().map(|tool| (&tool.tool, false)))?;
        Ok(Self {
            tools,
            schemas,
            tfs,
        })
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

    pub(crate) fn find(&self, name: &str, backend_ref: &str) -> Option<&NativeTool> {
        self.tools
            .iter()
            .find(|tool| tool.tool.name == name && tool.backend_ref == backend_ref)
    }

    pub(crate) async fn execute(
        &self,
        http: &HttpClient,
        tool: &NativeTool,
        arguments: Map<String, Value>,
        identity: &Identity,
        session_id: Option<&reqwest::header::HeaderValue>,
    ) -> Result<String> {
        self.execute_with_limit(http, tool, arguments, identity, session_id, None)
            .await
    }

    pub(crate) async fn execute_with_limit(
        &self,
        http: &HttpClient,
        tool: &NativeTool,
        mut arguments: Map<String, Value>,
        identity: &Identity,
        session_id: Option<&reqwest::header::HeaderValue>,
        max_bytes: Option<usize>,
    ) -> Result<String> {
        accept_file_argument(tool, &mut arguments);
        let arguments = self.schemas.arguments(&tool.tool, arguments)?;
        let mut request = bind_request(tool, &arguments)?;
        request.max_response_bytes = max_bytes;
        request.session_id = session_id.cloned();
        request.binary_response_limit = self.tfs.as_ref().map(|tfs| tfs.limit());
        self.read_uploads(&mut request).await?;
        let reply = http.call(&tool.backend_ref, &request, identity).await?;
        ensure!(
            (200..300).contains(&reply.status),
            "upstream error: status {}, body: {}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        );
        for upload in request
            .multipart_uploads
            .values()
            .chain(request.body_upload.iter())
        {
            upload.consume().await;
        }
        let content_type = reply
            .headers
            .get("Content-Type")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream");
        let attachment = reply.headers.get("Content-Disposition").is_some();
        if !reply.body.is_empty() && binary_response(content_type, attachment) {
            let tfs = self
                .tfs
                .as_ref()
                .context("binary upstream responses require broker.tfs")?;
            return Ok(serde_json::to_string(
                &tfs.publish_download(&tool.tool.name, &reply.body, content_type)
                    .await?,
            )?);
        }
        Ok(
            String::from_utf8(reply.body)
                .context("invalid UTF-8 in a textual upstream response")?,
        )
    }

    async fn read_uploads(&self, request: &mut HttpRequest) -> Result<()> {
        let content_type = request
            .content_type
            .as_deref()
            .unwrap_or("application/json");
        if content_type == "multipart/form-data" {
            if file_reference(&request.body).is_some() {
                request.body = json!({"file": request.body});
            }
            if let Some(fields) = request.body.as_object() {
                for (key, value) in fields {
                    if let Some(reference) = file_reference(value) {
                        let tfs = self
                            .tfs
                            .as_ref()
                            .context("file references require broker.tfs")?;
                        request
                            .multipart_uploads
                            .insert(key.clone(), tfs.uploaded_file(reference).await?);
                    }
                }
            }
        } else if binary_response(content_type, false) {
            if let Some(reference) = file_reference(&request.body) {
                let tfs = self
                    .tfs
                    .as_ref()
                    .context("file references require broker.tfs")?;
                request.body_upload = Some(tfs.uploaded_file(reference).await?);
            }
        }
        Ok(())
    }
}

fn accept_file_argument(tool: &NativeTool, arguments: &mut Map<String, Value>) {
    if arguments.contains_key("body") {
        return;
    }
    let Some(body) = tool.tool.input_schema["properties"].get("body") else {
        return;
    };
    if body["format"] == "binary" {
        if let Some(file) = arguments.remove("file") {
            arguments.insert("body".into(), file);
        }
    } else if tool
        .body_content_types
        .iter()
        .any(|t| t == "multipart/form-data")
    {
        if let Some(properties) = body["properties"].as_object() {
            let fields: Map<_, _> = properties
                .keys()
                .filter_map(|name| arguments.remove(name).map(|value| (name.clone(), value)))
                .collect();
            if !fields.is_empty() {
                arguments.insert("body".into(), Value::Object(fields));
            }
        }
    }
}

fn file_reference(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| {
        value.starts_with("@file://")
            || value.starts_with("@http://")
            || value.starts_with("@https://")
    })
}
