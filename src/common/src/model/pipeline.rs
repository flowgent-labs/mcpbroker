use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

use super::{
    database::DatabaseDialect,
    manifest::ManifestSpec,
    sql::SqlRestrictions,
    tool::{enabled, Tool},
    BackendKind,
};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VirtualTool {
    #[serde(flatten)]
    pub tool: Tool,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub pipeline: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub kind: StepKind,
    pub spec: StepSpec,
    pub require: Option<Require>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_each: Option<ForEach>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Call,
    Sql,
    Mongo,
    Command,
    Jq,
    Return,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct StepSpec {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub parse: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub args: Value,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<String>,
    #[serde(rename = "backend_ref", skip_serializing_if = "String::is_empty")]
    pub backend_ref: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<Query>,
    #[serde(
        rename = "sql_acl_ref",
        alias = "sql_acl",
        skip_serializing_if = "String::is_empty"
    )]
    pub sql_acl_ref: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub parameters: Value,
    #[serde(rename = "allowed_tables", skip_serializing_if = "Option::is_none")]
    pub allowed_tables: Option<Vec<String>>,
    #[serde(rename = "denied_tables", skip_serializing_if = "Option::is_none")]
    pub denied_tables: Option<Vec<String>>,
    #[serde(rename = "allowed_columns", skip_serializing_if = "Option::is_none")]
    pub allowed_columns: Option<Vec<String>>,
    #[serde(rename = "denied_columns", skip_serializing_if = "Option::is_none")]
    pub denied_columns: Option<Vec<String>>,
    #[serde(rename = "allowed_functions", skip_serializing_if = "Option::is_none")]
    pub allowed_functions: Option<Vec<String>>,
    #[serde(rename = "denied_functions", skip_serializing_if = "Option::is_none")]
    pub denied_functions: Option<Vec<String>>,
    #[serde(
        rename = "require_explicit_columns",
        skip_serializing_if = "Option::is_none"
    )]
    pub require_explicit_columns: Option<bool>,
    #[serde(
        rename = "allowed_collections",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_collections: Option<Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub body: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoke: Option<CommandInvoke>,
    #[serde(alias = "stdin_base64", skip_serializing_if = "String::is_empty")]
    pub stdin_base64: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    #[serde(alias = "max_response_bytes", skip_serializing_if = "Option::is_none")]
    pub max_response_bytes: Option<usize>,
    #[serde(
        rename = "output_mode",
        alias = "outputMode",
        skip_serializing_if = "String::is_empty"
    )]
    pub output_mode: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub output: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pool: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub retry: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Query {
    Text(String),
    Parameters(BTreeMap<String, Value>),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommandInvoke {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub shell: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, Value>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForEach {
    #[serde(rename = "in")]
    pub items: String,
    #[serde(default, rename = "as", skip_serializing_if = "String::is_empty")]
    pub item_name: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub concurrency: Value,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preserve_order: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub on_missing: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<Step>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub select: Option<Projection>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Projection {
    pub from: String,
    pub vars: BTreeMap<String, Value>,
    pub expr: String,
}

impl StepSpec {
    pub fn sql_restrictions(&self) -> SqlRestrictions {
        SqlRestrictions {
            allowed_tables: self.allowed_tables.clone().unwrap_or_default(),
            denied_tables: self.denied_tables.clone().unwrap_or_default(),
            allowed_columns: self.allowed_columns.clone().unwrap_or_default(),
            denied_columns: self.denied_columns.clone().unwrap_or_default(),
            allowed_functions: self.allowed_functions.clone().unwrap_or_default(),
            denied_functions: self.denied_functions.clone().unwrap_or_default(),
            require_explicit_columns: self.require_explicit_columns.unwrap_or(true),
        }
    }

    fn has_sql_options(&self) -> bool {
        self.allowed_tables.is_some()
            || self.denied_tables.is_some()
            || self.allowed_columns.is_some()
            || self.denied_columns.is_some()
            || self.allowed_functions.is_some()
            || self.denied_functions.is_some()
            || self.require_explicit_columns.is_some()
            || !self.parameters.is_null()
    }

    pub fn is_mcp_call(&self) -> bool {
        self.method.is_empty() && self.args.is_null()
    }

    pub fn timeout(&self) -> Result<Option<Duration>> {
        let timeout = self
            .timeout
            .as_deref()
            .map(humantime::parse_duration)
            .transpose()?;
        ensure!(
            timeout.is_none_or(|timeout| !timeout.is_zero()),
            "step timeout must be positive"
        );
        Ok(timeout)
    }

    pub fn response_limits(&self) -> Result<(Duration, usize)> {
        let timeout = self.timeout()?.unwrap_or(Duration::from_secs(30));
        let bytes = self.max_response_bytes.unwrap_or(1024 * 1024);
        ensure!(bytes > 0, "maxResponseBytes must be positive");
        Ok((timeout, bytes))
    }
}

impl VirtualTool {
    pub fn contains_mcp_call(&self) -> bool {
        fn contains(steps: &[Step]) -> bool {
            steps.iter().any(|step| {
                (step.kind == StepKind::Call && step.spec.is_mcp_call())
                    || step
                        .for_each
                        .as_ref()
                        .is_some_and(|iteration| contains(&iteration.before))
            })
        }
        contains(&self.pipeline)
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Require {
    pub non_empty: bool,
    pub field: String,
    pub message: String,
}

fn is_false(value: &bool) -> bool {
    !value
}
pub(super) fn validate_pipeline(
    manifest: &ManifestSpec,
    steps: &[Step],
    terminal: bool,
    depth: usize,
) -> Result<()> {
    ensure!(depth <= 16, "pipeline nesting exceeds 16");
    if terminal {
        ensure!(
            steps
                .last()
                .is_some_and(|step| step.kind == StepKind::Return),
            "pipeline requires a final return"
        );
    }
    let mut ids = BTreeSet::new();
    for (index, step) in steps.iter().enumerate() {
        ensure!(
            !step.id.is_empty()
                && step.id != "input"
                && !step.id.contains('.')
                && ids.insert(&step.id),
            "invalid or duplicate step ID {}",
            step.id
        );
        let spec = &step.spec;
        if let Some(iteration) = &step.for_each {
            ensure!(step.kind != StepKind::Return, "return cannot use for_each");
            ensure!(!iteration.items.is_empty(), "for_each requires in");
            ensure!(
                matches!(iteration.on_missing.as_str(), "" | "skip" | "error"),
                "invalid for_each onMissing"
            );
            validate_pipeline(manifest, &iteration.before, false, depth + 1)?;
        }
        let expected = match step.kind {
            StepKind::Call => Some((BackendKind::Api, "api")),
            StepKind::Sql | StepKind::Mongo => Some((BackendKind::Database, "database")),
            StepKind::Command => Some((BackendKind::Command, "command")),
            _ => None,
        };
        let backend = if let Some((kind, label)) = expected {
            Some(
                manifest
                    .backend(&spec.backend_ref)
                    .filter(|backend| backend.kind == kind)
                    .with_context(|| format!("spec.backend_ref must reference kind: {label}"))?,
            )
        } else {
            ensure!(
                spec.backend_ref.is_empty(),
                "this step does not accept backend_ref"
            );
            None
        };
        ensure!(
            step.kind == StepKind::Command || spec.invoke.is_none(),
            "invoke requires a command step"
        );
        if matches!(step.kind, StepKind::Sql | StepKind::Mongo) {
            ensure!(
                manifest
                    .sql_acls
                    .iter()
                    .any(|acl| acl.name == spec.sql_acl_ref),
                "unknown ACL {:?}",
                spec.sql_acl_ref
            );
        } else {
            ensure!(
                spec.sql_acl_ref.is_empty(),
                "this step does not accept sql_acl_ref"
            );
        }
        ensure!(
            step.kind == StepKind::Sql || !spec.has_sql_options(),
            "SQL restrictions and parameters require a sql step"
        );
        ensure!(
            step.kind == StepKind::Mongo || spec.allowed_collections.is_none(),
            "allowed_collections requires a mongo step"
        );
        match step.kind {
            StepKind::Call if spec.is_mcp_call() => {
                spec.response_limits()?;
                ensure!(
                    spec.via.is_empty(),
                    "MCP call relay hops belong on the backend"
                );
                ensure!(spec.query.is_none(), "MCP call uses vars for arguments");
                ensure!(
                    spec.tool.len() <= 128
                        && spec
                            .tool
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
                    "call tool must be a fixed MCP tool name"
                );
            }
            StepKind::Call => {
                spec.response_limits()?;
                ensure!(
                    manifest
                        .effective_upstreams()?
                        .contains_key(&spec.backend_ref),
                    "HTTP call requires a direct or CONNECT API backend"
                );
                if spec.method.is_empty() {
                    ensure!(
                        spec.args.is_object() || spec.args.is_string(),
                        "native call args must be an object or reference"
                    );
                    ensure!(
                        !spec.tool.is_empty()
                            && (manifest.needs_native_tools()
                                || manifest
                                    .native_tools
                                    .iter()
                                    .any(|tool| tool.tool.name == spec.tool
                                        && tool.backend_ref == spec.backend_ref)),
                        "unknown native tool {} for backend {}",
                        spec.tool,
                        spec.backend_ref
                    );
                } else {
                    reqwest::Method::from_bytes(spec.method.as_bytes())?;
                    ensure!(!spec.path.is_empty(), "HTTP call requires path");
                    ensure!(
                        spec.query
                            .as_ref()
                            .is_none_or(|query| matches!(query, Query::Parameters(_))),
                        "HTTP call query must be a mapping"
                    );
                }
                ensure!(
                    matches!(step.spec.pool.as_str(), "" | "default")
                        || manifest
                            .middleware
                            .http_client_pool
                            .contains_key(&step.spec.pool),
                    "unknown HTTP pool {}",
                    step.spec.pool
                );
                ensure!(
                    matches!(step.spec.retry.as_str(), "" | "default")
                        || manifest.middleware.retry.contains_key(&step.spec.retry),
                    "unknown HTTP retry policy {}",
                    step.spec.retry
                );
                if let Some(policy) = manifest.middleware.retry.get(&step.spec.retry) {
                    ensure!(
                        policy.max_retries == 0
                            || policy
                                .methods
                                .iter()
                                .any(|method| method.eq_ignore_ascii_case(&step.spec.method)),
                        "HTTP retry policy {} excludes {}",
                        step.spec.retry,
                        step.spec.method
                    );
                }
            }
            StepKind::Jq => ensure!(!step.spec.expr.is_empty(), "jq expression is required"),
            StepKind::Sql => {
                ensure!(
                    backend
                        .context("database backend is required")?
                        .database_dialect()?
                        != DatabaseDialect::Mongo,
                    "sql requires a SQL database backend"
                );
                spec.response_limits()?;
                if !spec.parameters.is_null() {
                    ensure!(
                        backend
                            .context("database backend is required")?
                            .database_dialect()?
                            == DatabaseDialect::Postgres,
                        "sql parameters require a PostgreSQL backend"
                    );
                    ensure!(
                        spec.parameters.is_array()
                            || spec
                                .parameters
                                .as_str()
                                .is_some_and(|reference| reference.starts_with('$')),
                        "sql parameters must be an array or reference"
                    );
                }
                ensure!(
                    matches!(&spec.query, Some(Query::Text(query)) if !query.trim().is_empty()),
                    "sql requires a query string"
                );
            }
            StepKind::Mongo => {
                ensure!(
                    backend
                        .context("database backend is required")?
                        .database_dialect()?
                        == DatabaseDialect::Mongo,
                    "mongo requires a MongoDB backend"
                );
                spec.response_limits()?;
                ensure!(
                    spec.allowed_collections
                        .as_ref()
                        .is_some_and(|collections| !collections.is_empty()),
                    "mongo requires allowed_collections"
                );
                ensure!(
                    matches!(&spec.query, Some(Query::Parameters(_)))
                        || matches!(&spec.query, Some(Query::Text(query)) if query.starts_with('$')),
                    "mongo requires a query object or reference"
                );
            }
            StepKind::Command => {
                ensure!(
                    step.spec.output_mode.is_empty()
                        || (step.spec.output.is_null() && matches!(step.spec.output_mode.as_str(), "inline" | "file")),
                    "command output_mode requires inline or file and cannot be combined with output"
                );
                let backend = backend.context("command backend is required")?;
                if let Some((relay, peer)) = manifest.transport_relay(backend)? {
                    ensure!(
                        step.spec.via.is_empty() || backend.via.is_empty(),
                        "configure command relay hops on the backend or step"
                    );
                    ensure!(
                        step.spec.via.is_empty() || !peer.uses_connect(),
                        "CONNECT uses the relay topology for additional hops"
                    );
                    validate_hops(relay, &step.spec.via, super::RELAY_NAMESPACE_SEPARATOR)?;
                } else {
                    ensure!(
                        step.spec.via.is_empty(),
                        "local command cannot specify relay hops"
                    );
                }
                spec.timeout()?;
                let invoke = spec.invoke.as_ref().context("command requires invoke")?;
                ensure!(
                    spec.args.is_null(),
                    "command arguments belong in invoke.args"
                );
                ensure!(!invoke.command.is_empty(), "command requires an executable");
                super::command::validate_subcommands(&invoke.command, &invoke.args)?;
                let input = &step.spec.stdin_base64;
                if !input.contains("{{") && !input.starts_with('$') {
                    super::command::decode_command_stdin(input)?;
                }
                if let Some(stream) = step.spec.output.get("stream").and_then(Value::as_str) {
                    if !stream.contains("{{") && !stream.starts_with('$') {
                        ensure!(stream == "stdout", "command output stream must be stdout");
                    }
                }
            }
            StepKind::Return if !terminal || index + 1 != steps.len() => {
                bail!("invalid pipeline terminal step {}", step.id)
            }
            _ => (),
        }
    }
    Ok(())
}

pub(super) fn validate_hops(peer: &str, via: &[String], separator: &str) -> Result<()> {
    ensure!(via.len() <= 4, "relay route has too many hops");
    let mut seen = BTreeSet::from([peer]);
    for hop in via {
        super::validate_namespace(hop, separator)?;
        ensure!(seen.insert(hop.as_str()), "relay route repeats a hop");
    }
    Ok(())
}
