use std::collections::BTreeMap;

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
    pub field: String,
    pub direction: SortDirection,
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
                offset: 0,
                limit: i64::from(query.limit),
            },
            Self::Find(query) => query.facts(database)?,
        };
        ensure!(
            (1..=100).contains(&facts.limit),
            "MongoDB limit must be between 1 and 100"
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
            "MongoDB allows up to 16 equality filters"
        );
        for (field, value) in &self.filter {
            ensure!(
                field_path(field)
                    && (value.is_null()
                        || value.is_boolean()
                        || value.is_number()
                        || value.as_str().is_some_and(|value| value.len() <= 1024)),
                "MongoDB filters require field names and scalar equality values"
            );
        }
        ensure!(
            self.projection.len() <= 32 && self.projection.iter().all(|field| field_path(field)),
            "MongoDB projection must contain up to 32 field names"
        );
        let sort_field = self.sort.as_ref().map(|sort| sort.field.as_str());
        ensure!(
            sort_field.is_none_or(field_path),
            "invalid MongoDB sort field"
        );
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
            offset: i64::from(self.offset),
            limit: i64::from(self.limit),
        })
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
