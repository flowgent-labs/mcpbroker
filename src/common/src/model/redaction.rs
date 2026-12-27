use anyhow::{ensure, Result};
use serde_json::Value;

const MASK: &str = "[redacted]";

fn sensitive(key: &str, value: &Value) -> bool {
    let key = key.to_ascii_lowercase().replace(['-', '_'], "");
    match key.as_str() {
        "clientkey" => value.as_str().is_some_and(|key| {
            !key.is_empty()
                && !key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        }),
        "password" | "token" | "apikey" | "authorization" | "proxyauthorization" | "cookie"
        | "setcookie" | "clientsecret" | "privatekey" | "encryptkey" | "secret" | "accesstoken"
        | "refreshtoken" | "webtoken" | "cookietoken" => {
            !value.is_null() && value.get("type").is_none() && value.get("$ref").is_none()
        }
        "endpoint" | "url" | "serverendpoint" | "discoveryurl" => {
            value.as_str().is_some_and(|value| {
                reqwest::Url::parse(value).is_ok_and(|url| {
                    !url.username().is_empty()
                        || url.password().is_some()
                        || url
                            .query_pairs()
                            .any(|(name, _)| sensitive(&name, &Value::Bool(true)))
                })
            })
        }
        _ => false,
    }
}

pub fn redact(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                if sensitive(key, child) {
                    *child = Value::String(MASK.into());
                } else {
                    redact(child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact),
        _ => {}
    }
}

pub fn restore(value: &mut Value, original: &Value) -> Result<()> {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                let saved = &original[key.as_str()];
                if child.as_str() == Some(MASK) {
                    ensure!(
                        sensitive(key, saved) && !saved.is_null(),
                        "a redacted value cannot be moved or copied"
                    );
                    *child = saved.clone();
                } else {
                    ensure!(
                        !sensitive(key, child) || child == saved,
                        "use a credential reference for {key}"
                    );
                    restore(child, saved)?;
                }
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter_mut().enumerate() {
                restore(child, &original[index])?;
            }
        }
        _ => {}
    }
    Ok(())
}
