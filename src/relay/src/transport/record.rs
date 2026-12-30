use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::{Map, Value};

include!(concat!(env!("OUT_DIR"), "/mcpbroker.relay.transport.rs"));

use rpc_record::Body as RpcBody;

impl RpcRecord {
    pub(super) fn from_rpc(message: &impl Serialize) -> Result<Self> {
        let mut fields = serde_json::to_value(message)?
            .as_object_mut()
            .map(std::mem::take)
            .context("relay RPC must be a JSON object")?;
        ensure!(
            fields.remove("jsonrpc").as_ref().and_then(Value::as_str) == Some("2.0"),
            "invalid JSON-RPC version"
        );
        let id_json = take_json(&mut fields, "id")?;
        let body = if let Some(method) = fields.remove("method") {
            RpcBody::Request(RpcRequest {
                method: serde_json::from_value(method)?,
                params_json: take_json(&mut fields, "params")?,
            })
        } else {
            ensure!(id_json.is_some(), "missing JSON-RPC response id");
            match (
                take_json(&mut fields, "result")?,
                take_json(&mut fields, "error")?,
            ) {
                (Some(result), None) => RpcBody::ResultJson(result),
                (None, Some(error)) => RpcBody::ErrorJson(error),
                _ => anyhow::bail!("invalid JSON-RPC response"),
            }
        };
        Ok(Self {
            id_json,
            body: Some(body),
            extensions_json: (!fields.is_empty())
                .then(|| serde_json::to_vec(&fields))
                .transpose()?,
        })
    }

    pub(super) fn into_json(self) -> Result<Vec<u8>> {
        let mut fields: Map<String, Value> = self
            .extensions_json
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()?
            .unwrap_or_default();
        fields.insert("jsonrpc".into(), "2.0".into());
        if let Some(id) = self.id_json {
            fields.insert("id".into(), serde_json::from_slice(&id)?);
        }
        match self.body.context("missing relay RPC body")? {
            RpcBody::Request(request) => {
                fields.insert("method".into(), request.method.into());
                if let Some(params) = request.params_json {
                    fields.insert("params".into(), serde_json::from_slice(&params)?);
                }
            }
            RpcBody::ResultJson(result) => {
                fields.insert("result".into(), serde_json::from_slice(&result)?);
            }
            RpcBody::ErrorJson(error) => {
                fields.insert("error".into(), serde_json::from_slice(&error)?);
            }
        }
        Ok(serde_json::to_vec(&fields)?)
    }
}

fn take_json(fields: &mut Map<String, Value>, name: &str) -> Result<Option<Vec<u8>>> {
    Ok(fields
        .remove(name)
        .as_ref()
        .map(serde_json::to_vec)
        .transpose()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn rpc_record_preserves_json_precision_presence_and_extensions() -> Result<()> {
        for json in [
            r#"{"jsonrpc":"2.0","method":"tools/call","id":9007199254740993,"params":{"value":1.234567890123456789},"_mcpbrokerTrace":{"traceparent":"fixture"}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":null,"result":null}"#,
            r#"{"jsonrpc":"2.0","id":"error","error":{"code":-32602,"message":"invalid input","data":[null,9007199254740995]}}"#,
        ] {
            let json: Value = serde_json::from_str(json)?;
            let encoded = RpcRecord::from_rpc(&json)?.encode_to_vec();
            let decoded = RpcRecord::decode(encoded.as_slice())?.into_json()?;
            assert_eq!(serde_json::from_slice::<Value>(&decoded)?, json);
        }
        Ok(())
    }
}
