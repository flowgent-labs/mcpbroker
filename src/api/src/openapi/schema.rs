use anyhow::{Context, Result};
use serde_json::{json, Map, Value};

use super::hash;

pub(super) struct Schemas<'a> {
    pub(super) doc: &'a Value,
    pub(super) definitions: Map<String, Value>,
}

impl Schemas<'_> {
    pub(super) fn normalize(&mut self, mut schema: Value) -> Result<Value> {
        let Some(obj) = schema.as_object_mut() else {
            return Ok(schema);
        };
        obj.remove("$id");
        obj.remove("$schema");
        if let Some(reference) = obj.get("$ref").and_then(Value::as_str) {
            let pointer = reference
                .strip_prefix('#')
                .context("bundle external schema references before importing")?;
            let key = format!("schema_{}", hash(pointer));
            if !self.definitions.contains_key(&key) {
                let referenced = self
                    .doc
                    .pointer(pointer)
                    .with_context(|| format!("unresolved schema reference #{pointer}"))?
                    .clone();
                self.definitions.insert(key.clone(), Value::Null);
                let referenced = self.normalize(referenced)?;
                self.definitions.insert(key.clone(), referenced);
            }
            obj.insert("$ref".into(), json!(format!("#/$defs/{key}")));
        }
        let nullable = obj.remove("nullable") == Some(Value::Bool(true))
            || obj.remove("x-nullable") == Some(Value::Bool(true));
        if obj.get("type") == Some(&json!("file")) {
            obj.insert("type".into(), json!("string"));
        }
        for (limit, inclusive) in [
            ("exclusiveMinimum", "minimum"),
            ("exclusiveMaximum", "maximum"),
        ] {
            if let Some(exclusive) = obj.get(limit).and_then(Value::as_bool) {
                obj.remove(limit);
                if exclusive {
                    if let Some(value) = obj.remove(inclusive) {
                        obj.insert(limit.into(), value);
                    }
                }
            }
        }
        for key in [
            "properties",
            "patternProperties",
            "dependentSchemas",
            "$defs",
            "definitions",
        ] {
            if let Some(map) = obj.get_mut(key).and_then(Value::as_object_mut) {
                for entry in map.values_mut() {
                    *entry = self.normalize(std::mem::take(entry))?;
                }
            }
        }
        for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
            if let Some(items) = obj.get_mut(key).and_then(Value::as_array_mut) {
                for entry in items {
                    *entry = self.normalize(std::mem::take(entry))?;
                }
            }
        }
        for key in [
            "items",
            "additionalProperties",
            "contains",
            "not",
            "if",
            "then",
            "else",
            "propertyNames",
        ] {
            if let Some(entry) = obj.get_mut(key) {
                *entry = self.normalize(std::mem::take(entry))?;
            }
        }
        if nullable {
            Ok(json!({"anyOf":[schema,{"type":"null"}]}))
        } else {
            Ok(schema)
        }
    }
}
