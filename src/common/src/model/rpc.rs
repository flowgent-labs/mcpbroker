use num_bigint::BigInt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, Serialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub params: Value,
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
    pub fn new(id: Option<Value>, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            method: method.into(),
            params,
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, RpcError> {
        let value: Value =
            serde_json::from_slice(bytes).map_err(|_| RpcError::new(-32700, "parse error"))?;
        let method = value
            .get("method")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if value.get("jsonrpc") != Some(&json!("2.0")) || method.is_none() {
            return Err(RpcError::new(-32600, "invalid request"));
        }
        let id = value.get("id").cloned();
        if id.as_ref().is_some_and(|id| id_key(id).is_none()) {
            return Err(RpcError::new(-32600, "invalid request id"));
        }
        Ok(Self::new(
            id,
            method.unwrap_or_default(),
            value.get("params").cloned().unwrap_or_default(),
        ))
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
