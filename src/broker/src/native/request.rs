use anyhow::{ensure, Result};
use mcp_broker_common::{
    model::{Location, NativeTool, Parameter},
    utils::json::string,
};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{Map, Value};

use crate::upstream::HttpRequest;

pub(super) fn bind_request(
    tool: &NativeTool,
    arguments: &Map<String, Value>,
) -> Result<HttpRequest> {
    let mut request = HttpRequest {
        method: tool.method.clone(),
        path: tool.path.clone(),
        ..HttpRequest::default()
    };
    let mut cookies = Vec::new();
    let mut form = Map::new();
    for parameter in &tool.parameters {
        let Some(value) = arguments
            .get(&parameter.name)
            .filter(|value| !value.is_null())
        else {
            continue;
        };
        let name = &parameter.name;
        match parameter.location {
            Location::Query => request.query.extend(query_parameter(parameter, value)),
            Location::Header => {
                request.headers.insert(
                    name.clone(),
                    simple_parameter(value, parameter.explode == Some(true), &str::to_owned),
                );
            }
            Location::Cookie => {
                cookies.push(format!("{}={}", encode(name), encode(&string(value))))
            }
            Location::FormData => {
                form.insert(name.clone(), value.clone());
            }
            Location::Path => {
                let explode = parameter.explode == Some(true);
                let value = match parameter.style.as_deref() {
                    Some("label") => {
                        let value = simple_parameter(value, explode, &encode);
                        format!(
                            ".{}",
                            if explode {
                                value.replace(',', ".")
                            } else {
                                value
                            }
                        )
                    }
                    Some("matrix") => match value {
                        Value::Object(map) if explode => map
                            .iter()
                            .map(|(key, value)| {
                                format!(";{}={}", encode(key), encode(&string(value)))
                            })
                            .collect(),
                        Value::Array(items) if explode => items
                            .iter()
                            .map(|value| format!(";{}={}", encode(name), encode(&string(value))))
                            .collect(),
                        _ => format!(
                            ";{}={}",
                            encode(name),
                            simple_parameter(value, false, &encode)
                        ),
                    },
                    _ => simple_parameter(value, explode, &encode),
                };
                request.path = request.path.replace(&format!("{{{name}}}"), &value);
            }
        }
    }
    ensure!(
        !request.path.contains(['{', '}']),
        "a path argument is missing"
    );
    if !cookies.is_empty() {
        request.headers.insert("cookie".into(), cookies.join("; "));
    }
    request.body = if form.is_empty() {
        arguments.get("body").cloned().unwrap_or_default()
    } else {
        Value::Object(form)
    };
    request.content_type = tool
        .body_content_types
        .iter()
        .find(|t| *t == "application/json")
        .or_else(|| tool.body_content_types.first())
        .cloned();
    Ok(request)
}

fn encode(value: &str) -> String {
    const SEGMENT: &percent_encoding::AsciiSet =
        &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');
    utf8_percent_encode(value, SEGMENT).to_string()
}

fn simple_parameter(value: &Value, explode: bool, encode: &impl Fn(&str) -> String) -> String {
    match value {
        Value::Array(values) => values
            .iter()
            .map(|value| encode(&string(value)))
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                format!(
                    "{}{}{}",
                    encode(key),
                    if explode { "=" } else { "," },
                    encode(&string(value))
                )
            })
            .collect::<Vec<_>>()
            .join(","),
        _ => encode(&string(value)),
    }
}

fn query_parameter(parameter: &Parameter, value: &Value) -> Vec<(String, String)> {
    let name = &parameter.name;
    let style = parameter.style.as_deref().unwrap_or("form");
    let explode = parameter.explode.unwrap_or(style == "form");
    match value {
        Value::Array(values) if explode => values
            .iter()
            .map(|value| (name.clone(), string(value)))
            .collect(),
        Value::Array(values) => {
            let separator = match style {
                "spaceDelimited" => " ",
                "pipeDelimited" => "|",
                "tabDelimited" => "\t",
                _ => ",",
            };
            vec![(
                name.clone(),
                values
                    .iter()
                    .map(string)
                    .collect::<Vec<_>>()
                    .join(separator),
            )]
        }
        Value::Object(map) if style == "deepObject" => map
            .iter()
            .map(|(key, value)| (format!("{name}[{key}]"), string(value)))
            .collect(),
        Value::Object(map) if explode => map
            .iter()
            .map(|(key, value)| (key.clone(), string(value)))
            .collect(),
        _ => vec![(name.clone(), simple_parameter(value, false, &str::to_owned))],
    }
}
