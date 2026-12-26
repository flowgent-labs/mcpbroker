use anyhow::{Context, Result};
use mcpbroker_common::utils::json::string;
use reqwest::{header, multipart, RequestBuilder};

use super::client::HttpRequest;

pub(super) fn attach_body(
    builder: RequestBuilder,
    request: &HttpRequest,
) -> Result<RequestBuilder> {
    let body = &request.body;
    let content_type = request
        .content_type
        .as_deref()
        .unwrap_or("application/json");
    if let Some(file) = &request.body_upload {
        return Ok(builder
            .header(header::CONTENT_TYPE, content_type)
            .body(file.bytes.clone()));
    }
    if body.is_null() {
        return Ok(builder);
    }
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
            let mut form = multipart::Form::new();
            for (key, value) in map {
                form = if let Some(file) = request.multipart_uploads.get(key) {
                    let part = multipart::Part::stream_with_length(
                        file.bytes.clone(),
                        file.bytes.len() as u64,
                    )
                    .file_name(file.name.clone())
                    .mime_str("application/octet-stream")?;
                    form.part(key.clone(), part)
                } else {
                    form.text(key.clone(), string(value))
                };
            }
            builder.multipart(form)
        }
        kind if kind == "application/json" || kind.ends_with("+json") => {
            builder.header(header::CONTENT_TYPE, kind).json(body)
        }
        kind => builder
            .header(header::CONTENT_TYPE, kind)
            .body(string(body)),
    };
    Ok(builder)
}
pub(crate) fn binary_response(value: &str, attachment: bool) -> bool {
    let media = value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    attachment
        || !(media.starts_with("text/")
            || media.ends_with("+json")
            || media.ends_with("+xml")
            || matches!(
                media.as_str(),
                "application/json"
                    | "application/javascript"
                    | "application/x-www-form-urlencoded"
                    | "application/xml"
            ))
}
