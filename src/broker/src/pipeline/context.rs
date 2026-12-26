use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

#[derive(Clone)]
pub struct Scope<'a> {
    pub input: &'a Value,
    pub outputs: BTreeMap<String, Value>,
    pub item: Option<(&'a str, Value)>,
    pub request_id: &'a str,
    pub mcp_request_id: &'a str,
    pub timestamp: &'a str,
}

impl Scope<'_> {
    pub fn resolve(&self, value: &Value) -> Result<Value> {
        match value {
            Value::String(text) => self.reference(text),
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| Ok((key.clone(), self.resolve(value)?)))
                .collect::<Result<Map<_, _>>>()
                .map(Value::Object),
            Value::Array(items) => items
                .iter()
                .map(|value| self.resolve(value))
                .collect::<Result<Vec<_>>>()
                .map(Value::Array),
            _ => Ok(value.clone()),
        }
    }

    pub fn reference(&self, text: &str) -> Result<Value> {
        let text = text.trim();
        let Some(path) = text.strip_prefix('$') else {
            return Ok(json!(text));
        };
        let (root, subpath) = path.split_once('.').unwrap_or((path, ""));
        let base = match root {
            "input" => self.input,
            name if self.item.as_ref().is_some_and(|(item, _)| *item == name) => {
                &self.item.as_ref().unwrap().1
            }
            name => self
                .outputs
                .get(name)
                .or_else(|| self.item.is_none().then(|| self.input.get(name)).flatten())
                .with_context(|| format!("unresolved reference {text:?}"))?,
        };
        navigate(base, subpath)
            .cloned()
            .with_context(|| format!("unresolved reference {text:?}"))
    }

    pub fn from(&self, text: &str) -> Result<Value> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Value::Null);
        }
        if text.starts_with(['{', '[']) {
            if let Ok(value) = serde_json::from_str(text) {
                return Ok(value);
            }
        }
        self.reference(text)
    }

    fn template(&self, text: &str, substitute: impl Fn(Value) -> Result<String>) -> Result<String> {
        let mut out = String::new();
        let mut remaining = text;
        while let Some((prefix, rest)) = remaining.split_once("{{") {
            out.push_str(prefix);
            let (expression, suffix) = rest
                .split_once("}}")
                .context("unterminated command template")?;
            let expression = expression
                .trim()
                .strip_prefix('.')
                .context("command template requires a dotted reference")?;
            let value = match expression {
                "request_id" => json!(self.request_id),
                "mcp_request_id" => json!(self.mcp_request_id),
                "timestamp" => json!(self.timestamp),
                expression => self.reference(&format!("${expression}"))?,
            };
            out.push_str(&substitute(value)?);
            remaining = suffix;
        }
        out.push_str(remaining);
        Ok(out)
    }

    pub(super) fn stdin(&self, text: &str) -> Result<String> {
        let string = |value: Value| match value {
            Value::String(text) => Ok(text),
            _ => bail!("stdin_base64 must resolve to a string"),
        };
        if text.contains("{{") {
            self.template(text, string)
        } else if text.starts_with('$') {
            string(self.reference(text)?)
        } else {
            Ok(text.to_owned())
        }
    }

    pub fn render(&self, value: &Value) -> Result<Value> {
        match value {
            Value::String(text) if text.contains("{{") => self
                .template(text, |value| {
                    Ok(mcpbroker_common::utils::json::string(&value))
                })
                .map(Value::String),
            Value::String(text) if text.starts_with('$') => {
                let root = text[1..].split('.').next().unwrap_or_default();
                if root == "input"
                    || self.outputs.contains_key(root)
                    || self.item.as_ref().is_some_and(|(name, _)| root == *name)
                {
                    self.reference(text)
                } else {
                    Ok(value.clone())
                }
            }
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| Ok((key.clone(), self.render(value)?)))
                .collect::<Result<Map<_, _>>>()
                .map(Value::Object),
            Value::Array(items) => items
                .iter()
                .map(|value| self.render(value))
                .collect::<Result<Vec<_>>>()
                .map(Value::Array),
            _ => self.resolve(value),
        }
    }
}

pub fn navigate<'a>(mut value: &'a Value, path: &str) -> Result<&'a Value> {
    if path.is_empty() {
        return Ok(value);
    }
    for part in path.split('.') {
        value = match value {
            Value::Object(obj) => obj.get(part),
            Value::Array(items) => part
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get(index)),
            _ => bail!("cannot navigate into a scalar"),
        }
        .with_context(|| format!("field {part:?} not found"))?;
    }
    Ok(value)
}

pub(crate) struct Caller {
    pub(crate) identity: mcpbroker_common::auth::oidc::Identity,
    pub(crate) request_id: String,
    pub(crate) tool_name: String,
    pub(crate) session_id: Option<reqwest::header::HeaderValue>,
    pub(crate) meta: Option<Map<String, Value>>,
}

pub(super) fn parse_response(data: &[u8], mode: &str) -> Result<Value> {
    match serde_json::from_slice(data) {
        Ok(value) => Ok(value),
        Err(error) if mode == "json" => Err(error).context("failed to parse response as JSON"),
        Err(_) => Ok(json!(String::from_utf8_lossy(data))),
    }
}
