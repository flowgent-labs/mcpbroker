use num_bigint::BigInt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

#[derive(Clone, Debug, Serialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub params: Value,
    #[serde(flatten)]
    extensions: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_value"
    )]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

fn present_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn data(mut self, value: Value) -> Self {
        self.data = Some(value);
        self
    }
}

impl JsonRpcRequest {
    pub fn set_relay_endpoint(&mut self, endpoint: &str) {
        self.extensions
            .insert("_mcpbrokerEndpoint".into(), json!(endpoint));
    }

    pub fn take_relay_endpoint(&mut self) -> Result<Option<String>, RpcError> {
        self.extensions
            .remove("_mcpbrokerEndpoint")
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| RpcError::new(-32602, "invalid dynamic service endpoint"))
            })
            .transpose()
    }

    // This carrier only exists between the two readers of a file mailbox.
    pub fn set_relay_trace(&mut self, headers: &axum::http::HeaderMap) {
        let carrier: Map<String, Value> = ["traceparent", "tracestate"]
            .into_iter()
            .filter_map(|key| {
                Some((
                    key.into(),
                    Value::String(headers.get(key)?.to_str().ok()?.into()),
                ))
            })
            .collect();
        self.extensions.remove("_mcpbrokerTrace");
        if !carrier.is_empty() {
            self.extensions
                .insert("_mcpbrokerTrace".into(), Value::Object(carrier));
        }
    }

    pub fn take_relay_trace(&mut self) -> axum::http::HeaderMap {
        let mut headers = axum::http::HeaderMap::new();
        if let Some(Value::Object(values)) = self.extensions.remove("_mcpbrokerTrace") {
            for key in ["traceparent", "tracestate"] {
                if let Some(value) = values
                    .get(key)
                    .and_then(Value::as_str)
                    .and_then(|value| value.parse().ok())
                {
                    headers.insert(key, value);
                }
            }
        }
        headers
    }

    pub fn new(id: Option<Value>, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            method: method.into(),
            params,
            extensions: Map::new(),
        }
    }

    pub fn tool_call(id: Value, name: String, arguments: Value) -> Self {
        Self::new(
            Some(id),
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, RpcError> {
        let value: Value =
            serde_json::from_slice(bytes).map_err(|_| RpcError::new(-32700, "parse error"))?;
        let Value::Object(mut fields) = value else {
            return Err(RpcError::new(-32600, "invalid request"));
        };
        let method = match fields.remove("method") {
            Some(Value::String(method)) if !method.is_empty() => method,
            _ => return Err(RpcError::new(-32600, "invalid request")),
        };
        if fields.remove("jsonrpc") != Some(json!("2.0")) {
            return Err(RpcError::new(-32600, "invalid request"));
        }
        let id = fields.remove("id");
        if id.as_ref().is_some_and(|id| id_key(id).is_none()) {
            return Err(RpcError::new(-32600, "invalid request id"));
        }
        let params = fields.remove("params").unwrap_or_default();
        Ok(Self {
            jsonrpc: "2.0",
            id,
            method,
            params,
            extensions: fields,
        })
    }
}

impl JsonRpcResponse {
    pub fn new(id: Value, outcome: Result<Value, RpcError>) -> Self {
        let (result, error) = match outcome {
            Ok(value) => (Some(value), None),
            Err(error) => (None, Some(error)),
        };
        Self {
            jsonrpc: "2.0".into(),
            id,
            result,
            error,
        }
    }

    pub fn into_result(self) -> Result<Value, RpcError> {
        match (self.result, self.error) {
            (Some(result), None) => Ok(result),
            (None, Some(error)) => Err(error),
            _ => Err(RpcError::new(-32603, "invalid response")),
        }
    }
}

pub fn id_key(id: &Value) -> Option<String> {
    match id {
        Value::Null => Some("null".into()),
        Value::String(value) => Some(format!("s:{value}")),
        Value::Number(value) => {
            let value = value.to_string();
            let (sign, value) = value
                .strip_prefix('-')
                .map_or(("", value.as_str()), |rest| ("-", rest));
            let (mantissa, exponent) = value.split_once(['e', 'E']).unwrap_or((value, "0"));
            let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
            let digits = format!("{whole}{fraction}");
            let digits = digits.trim_start_matches('0');
            if digits.is_empty() {
                return Some("n:0".into());
            }
            let significant = digits.trim_end_matches('0');
            let exponent = exponent.parse::<BigInt>().ok()?
                + BigInt::from(digits.len() - significant.len())
                - BigInt::from(fraction.len());
            Some(format!("n:{sign}{significant}e{exponent}"))
        }
        _ => None,
    }
}
