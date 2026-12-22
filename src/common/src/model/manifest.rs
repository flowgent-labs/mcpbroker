use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{AuthConfig, Performance};

use super::{
    egress::HttpMiddleware,
    pipeline::{validate_pipeline, VirtualTool},
    tool::NativeTool,
    upstream::{url, Upstream},
};

macro_rules! resource_version {
    ($group:literal, $version:literal) => {
        pub const GROUP: &str = $group;
        pub const VERSION: &str = $version;
        pub const API_VERSION: &str = concat!($group, "/", $version);
    };
}

resource_version!("mcpbroker.io", "v1");
pub const PLURAL: &str = "virtualmcpservers";
pub const KIND: &str = "VirtualMCPServer";
pub const DESCRIPTION_ANNOTATION: &str = "mcpbroker.io/description";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub api_version: String,
    pub kind: String,
    pub metadata: Metadata,
    pub spec: ManifestSpec,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestSpec {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub deployment: DeploymentMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,
    pub performance: Performance,
    pub upstream: BTreeMap<String, Upstream>,
    pub native_tools: Vec<NativeTool>,
    pub virtual_tools: Vec<VirtualTool>,
    pub command_relay_endpoint: Option<String>,
    pub middleware: HttpMiddleware,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentMode {
    #[default]
    Host,
    Docker,
    K8sEnvoy,
}

pub fn validate_name(name: &str) -> Result<()> {
    let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    ensure!(
        !name.is_empty()
            && name.len() <= 63
            && name.bytes().all(|b| allowed(b) || b == b'-')
            && name.bytes().next().is_some_and(allowed)
            && name.bytes().last().is_some_and(allowed),
        "name must be a lowercase DNS label of at most 63 characters"
    );
    Ok(())
}

impl Manifest {
    pub fn description(&self) -> &str {
        self.metadata
            .annotations
            .get(DESCRIPTION_ANNOTATION)
            .map_or(self.spec.description.as_str(), String::as_str)
    }

    pub fn parse(source: &str) -> Result<Self> {
        let mut manifests = Self::parse_documents(source)?;
        ensure!(
            manifests.len() == 1,
            "expected one VirtualMCPServer document"
        );
        Ok(manifests.remove(0))
    }

    pub fn parse_documents(source: &str) -> Result<Vec<Self>> {
        let mut manifests = Vec::new();
        for document in serde_yaml::Deserializer::from_str(source) {
            let mut data = serde_yaml::Value::deserialize(document)?;
            if data.is_null() {
                continue;
            }
            data.apply_merge()?;
            manifests.push(Self::from_resource(serde_json::to_value(data)?)?);
        }
        Ok(manifests)
    }

    pub fn from_resource(mut data: Value) -> Result<Self> {
        if let Some(resource) = data.as_object_mut() {
            resource.remove("status");
            if let Some(metadata) = resource.get_mut("metadata").and_then(Value::as_object_mut) {
                for key in [
                    "creationTimestamp",
                    "deletionGracePeriodSeconds",
                    "deletionTimestamp",
                    "finalizers",
                    "generation",
                    "managedFields",
                    "resourceVersion",
                    "selfLink",
                    "uid",
                    "ownerReferences",
                    "generateName",
                ] {
                    metadata.remove(key);
                }
            }
        }
        let manifest: Self = serde_json::from_value(data)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn read(path: &Path) -> Result<Self> {
        let source =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        Self::parse(&source).with_context(|| format!("validate {}", path.display()))
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.api_version == API_VERSION && self.kind == KIND,
            "expected {API_VERSION} {KIND}"
        );
        validate_name(&self.metadata.name)?;
        if let Some(namespace) = &self.metadata.namespace {
            validate_name(namespace).context("invalid metadata.namespace")?;
        }
        self.spec.middleware.validate()?;
        ensure!(
            self.spec.performance.max_concurrency != Some(0),
            "max_concurrency must be positive"
        );
        for upstream in self.spec.upstream.values() {
            url(&upstream.endpoint)?;
            if upstream.auth.oidc.enabled {
                url(&upstream.auth.oidc.discovery_url)?;
                ensure!(
                    !upstream.auth.oidc.client_id.is_empty(),
                    "upstream OIDC requires a client_id"
                );
            }
        }
        if let Some(endpoint) = &self.spec.command_relay_endpoint {
            url(endpoint)?;
        }
        let mut names = BTreeSet::new();
        for tool in self
            .spec
            .native_tools
            .iter()
            .map(|item| &item.tool)
            .chain(self.spec.virtual_tools.iter().map(|item| &item.tool))
        {
            ensure!(
                !tool.name.is_empty()
                    && tool.name.len() <= 128
                    && tool
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                "invalid tool name {}",
                tool.name
            );
            ensure!(
                names.insert(tool.name.to_ascii_lowercase()),
                "duplicate tool {}",
                tool.name
            );
            ensure!(
                tool.input_schema.get("type").and_then(Value::as_str) == Some("object"),
                "tool {} input schema must be an object schema",
                tool.name
            );
            jsonschema::validator_for(&tool.input_schema)
                .map_err(|e| anyhow::anyhow!("tool {}: {e}", tool.name))?;
        }
        for native in &self.spec.native_tools {
            ensure!(
                self.spec.upstream.contains_key(&native.upstream),
                "tool {} has an unknown upstream",
                native.tool.name
            );
            reqwest::Method::from_bytes(native.method.as_bytes())?;
            ensure!(
                native.path.starts_with('/') && !native.path.starts_with("//"),
                "tool {} requires an origin-relative path",
                native.tool.name
            );
        }
        for virtual_tool in self.spec.virtual_tools.iter().filter(|tool| tool.enabled) {
            validate_pipeline(&self.spec, &virtual_tool.pipeline, false, 0)
                .with_context(|| format!("tool {}", virtual_tool.tool.name))?;
        }
        Ok(())
    }
}
