use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Result};
use cel_interpreter::{Context as CelContext, Program};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::acl::require_allow;

#[derive(Deserialize)]
#[serde(untagged)]
pub enum MongoQuery {
    List(MongoList),
    Find(MongoFind),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoList {
    #[serde(rename = "operation")]
    _operation: MongoOperation,
    pub limit: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MongoOperation {
    ListCollections,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoFind {
    pub collection: String,
    #[serde(default)]
    pub filter: BTreeMap<String, Value>,
    #[serde(default)]
    pub projection: Vec<String>,
    pub sort: Option<MongoSort>,
    #[serde(default)]
    pub offset: u32,
    pub limit: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoSort {
    #[serde(alias = "field")]
    fields: MongoSortFields,
    pub direction: SortDirection,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MongoSortFields {
    Single(String),
    Multiple(Vec<String>),
}

impl MongoSort {
    pub fn fields(&self) -> &[String] {
        match &self.fields {
            MongoSortFields::Single(field) => std::slice::from_ref(field),
            MongoSortFields::Multiple(fields) => fields,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Serialize)]
struct Facts<'a> {
    verb: &'static str,
    database: &'a str,
    collection: Option<&'a str>,
    filter_fields: Vec<&'a str>,
    projection_fields: &'a [String],
    sort_field: Option<&'a str>,
    sort_fields: &'a [String],
    offset: i64,
    limit: i64,
}

impl MongoQuery {
    pub fn authorize(
        &self,
        acl: &Program,
        database: &str,
        allowed_collections: &[String],
    ) -> Result<()> {
        let facts = match self {
            Self::List(query) => Facts {
                verb: "list_collections",
                database,
                collection: None,
                filter_fields: Vec::new(),
                projection_fields: &[],
                sort_field: None,
                sort_fields: &[],
                offset: 0,
                limit: i64::from(query.limit),
            },
            Self::Find(query) => query.facts(database)?,
        };
        ensure!(
            (1..=500).contains(&facts.limit),
            "MongoDB limit must be between 1 and 500"
        );
        let collection = facts.collection;
        let mut context = CelContext::default();
        context.add_variable("allowed_collections", allowed_collections)?;
        context.add_variable("mongo", facts)?;
        require_allow(acl, &context, "MongoDB")?;
        ensure!(
            collection.is_none_or(|name| collection_allowed(name, allowed_collections)),
            "MongoDB collection is outside allowed_collections"
        );
        Ok(())
    }
}

impl MongoFind {
    fn facts<'a>(&'a self, database: &'a str) -> Result<Facts<'a>> {
        ensure!(
            collection_name(&self.collection),
            "invalid MongoDB collection"
        );
        ensure!(
            self.filter.len() <= 16,
            "MongoDB allows filters on up to 16 fields"
        );
        for (field, value) in &self.filter {
            ensure!(
                field_path(field) && filter_value(value),
                "MongoDB filters require field names and scalar values or approved comparisons"
            );
        }
        ensure!(
            self.projection.len() <= 32 && self.projection.iter().all(|field| field_path(field)),
            "MongoDB projection must contain up to 32 field names"
        );
        let sort_fields = self.sort.as_ref().map_or(&[][..], MongoSort::fields);
        if self.sort.is_some() {
            ensure!(
                (1..=8).contains(&sort_fields.len())
                    && sort_fields.iter().all(|field| field_path(field))
                    && sort_fields.iter().collect::<BTreeSet<_>>().len() == sort_fields.len(),
                "MongoDB sort requires one to eight distinct field names"
            );
        }
        let sort_field = match sort_fields {
            [field] => Some(field.as_str()),
            _ => None,
        };
        ensure!(
            self.offset <= 10_000,
            "MongoDB offset must not exceed 10000"
        );
        Ok(Facts {
            verb: "find",
            database,
            collection: Some(&self.collection),
            filter_fields: self.filter.keys().map(String::as_str).collect(),
            projection_fields: &self.projection,
            sort_field,
            sort_fields,
            offset: i64::from(self.offset),
            limit: i64::from(self.limit),
        })
    }
}

pub fn comparison_operator(name: &str) -> Option<&'static str> {
    match name {
        "eq" => Some("$eq"),
        "ne" => Some("$ne"),
        "gt" => Some("$gt"),
        "gte" => Some("$gte"),
        "lt" => Some("$lt"),
        "lte" => Some("$lte"),
        _ => None,
    }
}

fn filter_value(value: &Value) -> bool {
    let comparable = |value: &Value| {
        value.is_number() || value.as_str().is_some_and(|value| value.len() <= 1024)
    };
    match value.as_object() {
        Some(comparisons) => {
            !comparisons.is_empty()
                && comparisons.iter().all(|(operator, value)| {
                    comparison_operator(operator).is_some() && comparable(value)
                })
        }
        None => value.is_null() || value.is_boolean() || comparable(value),
    }
}

pub fn collection_allowed(name: &str, allowed: &[String]) -> bool {
    collection_name(name)
        && allowed
            .iter()
            .any(|pattern| pattern == "*" || pattern == name)
}

fn collection_name(value: &str) -> bool {
    value.len() <= 128
        && !value.starts_with("system.")
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        })
}

fn field_path(value: &str) -> bool {
    value.len() <= 128
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
}
