use anyhow::{Context, Result};
use mcp_broker_common::utils::json::string;
use reqwest::{header, RequestBuilder};
use serde_json::Value;

pub(super) fn attach_body(
    builder: RequestBuilder,
    body: Value,
    content_type: Option<&str>,
) -> Result<RequestBuilder> {
    if body.is_null() {
        return Ok(builder);
    }
    let content_type = content_type.unwrap_or("application/json");
    let builder = match content_type {
        "application/x-www-form-urlencoded" => {
            let map = body.as_object().context("form body must be an object")?;
            builder.form(
                &map.iter()
                    .map(|(key, value)| (key, string(value)))
                    .collect::<Vec<_>>(),
            )
        }
        "multipart/form-data" => {
            let map = body
                .as_object()
                .context("multipart body must be an object")?;
            let form = map
                .iter()
                .fold(reqwest::multipart::Form::new(), |form, (key, value)| {
                    form.text(key.clone(), string(value))
                });
            builder.multipart(form)
        }
        kind if kind == "application/json" || kind.ends_with("+json") => {
            builder.header(header::CONTENT_TYPE, kind).json(&body)
        }
        kind => builder
            .header(header::CONTENT_TYPE, kind)
            .body(string(&body)),
    };
    Ok(builder)
}
