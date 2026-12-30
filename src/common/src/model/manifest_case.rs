//! Adapts fixed configuration structs used by both the main config and the CRD.
use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub(super) fn serialize<T: Serialize, S: Serializer>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let value = serde_json::to_value(value).map_err(serde::ser::Error::custom)?;
    convert(value, &|key| {
        let mut parts = key.split('_');
        let mut name = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            let mut chars = part.chars();
            name.extend(chars.next().into_iter().flat_map(char::to_uppercase));
            name.extend(chars);
        }
        Ok(name)
    })
    .map_err(serde::ser::Error::custom)?
    .serialize(serializer)
}

pub(super) fn deserialize<'de, T: DeserializeOwned, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    let value = convert(Value::deserialize(deserializer)?, &|key| {
        if key.contains('_') || !key.starts_with(|c: char| c.is_ascii_lowercase()) {
            return Err(format!("expected a camelCase field, got {key}"));
        }
        let mut name = String::new();
        for ch in key.chars() {
            if ch.is_ascii_uppercase() {
                name.push('_');
            }
            name.push(ch.to_ascii_lowercase());
        }
        Ok(name)
    })
    .map_err(serde::de::Error::custom)?;
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

fn convert(value: Value, key: &impl Fn(&str) -> Result<String, String>) -> Result<Value, String> {
    match value {
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| Ok((key(&name)?, convert(value, key)?)))
            .collect::<Result<_, _>>()
            .map(Value::Object),
        Value::Array(items) => items
            .into_iter()
            .map(|value| convert(value, key))
            .collect::<Result<_, _>>()
            .map(Value::Array),
        value => Ok(value),
    }
}
