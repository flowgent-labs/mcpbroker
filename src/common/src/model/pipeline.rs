use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

use super::{
    manifest::ManifestSpec,
    tool::{enabled, Tool},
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
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Call,
    Proxy,
    Http,
    Jq,
    Foreach,
    Emit,
    Return,
    Command,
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
    #[serde(skip_serializing_if = "String::is_empty")]
    pub upstream: String,
    #[serde(alias = "transport", skip_serializing_if = "String::is_empty")]
    pub relay: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<String>,
    #[serde(alias = "target", skip_serializing_if = "String::is_empty")]
    pub backend: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub query: BTreeMap<String, Value>,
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
    #[serde(rename = "in", skip_serializing_if = "String::is_empty")]
    pub items: String,
    #[serde(rename = "as", skip_serializing_if = "String::is_empty")]
    pub item_name: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub concurrency: Value,
    #[serde(skip_serializing_if = "is_false")]
    pub preserve_order: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub on_missing: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pipeline: Vec<Step>,
    #[serde(rename = "mode", skip_serializing)]
    _legacy_mode: Option<LegacyCommandMode>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shell: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(alias = "stdin_base64", skip_serializing_if = "String::is_empty")]
    pub stdin_base64: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, Value>,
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

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyCommandMode {
    #[serde(rename = "")]
    Default,
    Direct,
    Jsonrpc2,
}

impl StepSpec {
    pub fn proxy_limits(&self) -> Result<(Duration, usize)> {
        ensure!(
            !self.upstream.is_empty()
                && self
                    .upstream
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)),
            "proxy upstream must be a fixed upstream name"
        );
        ensure!(
            (1..=128).contains(&self.tool.len())
                && self
                    .tool
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
            "proxy tool must be a fixed MCP tool name"
        );
        let timeout = humantime::parse_duration(self.timeout.as_deref().unwrap_or("30s"))?;
        let bytes = self.max_response_bytes.unwrap_or(1024 * 1024);
        ensure!(
            !timeout.is_zero() && bytes > 0,
            "proxy timeout and max response bytes must be positive"
        );
        Ok((timeout, bytes))
    }
}

impl VirtualTool {
    pub fn contains_proxy(&self) -> bool {
        fn contains(steps: &[Step]) -> bool {
            steps
                .iter()
                .any(|step| step.kind == StepKind::Proxy || contains(&step.spec.pipeline))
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
    nested: bool,
    depth: usize,
) -> Result<()> {
    ensure!(depth <= 16, "pipeline nesting exceeds 16");
    let terminal = if nested {
        StepKind::Emit
    } else {
        StepKind::Return
    };
    ensure!(
        steps.last().is_some_and(|step| step.kind == terminal),
        "pipeline requires a final {}",
        if nested { "emit" } else { "return" }
    );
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
        match step.kind {
            StepKind::Call => ensure!(
                manifest
                    .native_tools
                    .iter()
                    .any(|tool| tool.tool.name == step.spec.tool),
                "unknown native tool {}",
                step.spec.tool
            ),
            StepKind::Proxy => {
                step.spec.proxy_limits()?;
                let separator = super::RELAY_NAMESPACE_SEPARATOR;
                super::validate_namespace(&step.spec.upstream, separator)?;
                validate_hops(&step.spec.relay, &step.spec.via, separator)?;
                if step.spec.relay.is_empty() {
                    ensure!(
                        step.spec.via.is_empty(),
                        "relay hops require a relay backend"
                    );
                    ensure!(
                        manifest
                            .effective_upstreams()?
                            .contains_key(&step.spec.upstream),
                        "unknown MCP upstream"
                    );
                } else {
                    let relay = manifest
                        .backends
                        .get(&step.spec.relay)
                        .context("unknown relay backend")?;
                    ensure!(
                        relay.kind == super::BackendKind::Relay,
                        "proxy relay must be a relay backend"
                    );
                    if relay.relay_protocol.as_deref() == Some("connect") {
                        let upstreams = manifest.effective_upstreams()?;
                        let target = upstreams
                            .get(&step.spec.upstream)
                            .context("unknown CONNECT upstream")?;
                        ensure!(
                            step.spec.via.is_empty()
                                && super::url(&target.endpoint)?.scheme() == "https",
                            "CONNECT requires an HTTPS upstream and configured proxy topology"
                        );
                    }
                }
            }
            StepKind::Http => {
                ensure!(
                    manifest
                        .effective_upstreams()?
                        .contains_key(&step.spec.upstream),
                    "unknown HTTP upstream {}",
                    step.spec.upstream
                );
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
            StepKind::Foreach => validate_pipeline(manifest, &step.spec.pipeline, true, depth + 1)?,
            StepKind::Command => {
                ensure!(
                    step.spec.output_mode.is_empty()
                        || (step.spec.output.is_null() && matches!(step.spec.output_mode.as_str(), "inline" | "file")),
                    "command output_mode requires inline or file and cannot be combined with output"
                );
                ensure!(
                    !step.spec.backend.is_empty(),
                    "command requires spec.backend"
                );
                let backend = manifest
                    .backends
                    .get(&step.spec.backend)
                    .context("unknown command backend")?;
                ensure!(
                    backend.kind == super::BackendKind::Command,
                    "spec.backend must name a command backend"
                );
                if backend.endpoint.is_empty() {
                    ensure!(
                        step.spec.via.is_empty(),
                        "local command cannot specify relay hops"
                    );
                } else {
                    manifest.resolve_command_backend(&step.spec.backend)?;
                    validate_hops(
                        &backend.endpoint,
                        &step.spec.via,
                        super::RELAY_NAMESPACE_SEPARATOR,
                    )?;
                }
                ensure!(
                    !step.spec.command.is_empty(),
                    "command requires an executable"
                );
                super::command::validate_subcommands(&step.spec.command, &step.spec.args)?;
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
            StepKind::Emit | StepKind::Return
                if step.kind != terminal || index + 1 != steps.len() =>
            {
                bail!("invalid pipeline terminal step {}", step.id)
            }
            _ => (),
        }
    }
    Ok(())
}

fn validate_hops(peer: &str, via: &[String], separator: &str) -> Result<()> {
    ensure!(via.len() <= 4, "relay route has too many hops");
    let mut seen = BTreeSet::from([peer]);
    for hop in via {
        super::validate_namespace(hop, separator)?;
        ensure!(seen.insert(hop.as_str()), "relay route repeats a hop");
    }
    Ok(())
}
