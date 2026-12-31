use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{AuthConfig, Performance};

use super::{
    acl::{self, Acl},
    backend::{
        validate_backend_name, validate_namespace, Backend, BackendKind, NamespaceSeparator,
        RELAY_NAMESPACE_SEPARATOR,
    },
    egress::HttpMiddleware,
    pipeline::{validate_hops, validate_pipeline, Step, StepKind, VirtualTool},
    tool::{NativeTool, NativeToolExpose, NativeToolGroup},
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(with = "super::manifest_case")]
    pub auth: Option<AuthConfig>,
    #[serde(with = "super::manifest_case")]
    pub performance: Performance,
    #[serde(skip_serializing_if = "super::BackendCatalog::is_empty")]
    pub backends: super::BackendCatalog,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sql_acls: Vec<Acl>,
    #[serde(rename = "nativeTools", skip_serializing_if = "Option::is_none")]
    pub native_tool_groups: Option<Vec<NativeToolGroup>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expose: Option<NativeToolExpose>,
    #[serde(rename = "resolvedNativeTools", skip_serializing_if = "Vec::is_empty")]
    pub native_tools: Vec<NativeTool>,
    pub virtual_tools: Vec<VirtualTool>,
    pub middleware: HttpMiddleware,
}

impl ManifestSpec {
    pub fn backend(&self, name: &str) -> Option<&Backend> {
        self.backends.iter().find(|backend| backend.name == name)
    }

    pub fn needs_native_tools(&self) -> bool {
        self.native_tools.is_empty()
            && self.native_tool_groups.as_ref().map_or_else(
                || {
                    self.backend("default").is_some_and(|backend| {
                        backend.openapi.is_some() || backend.openapi_ref.is_some()
                    })
                },
                |groups| !groups.is_empty(),
            )
    }

    pub fn effective_upstreams(&self) -> Result<BTreeMap<String, Upstream>> {
        let mut result = BTreeMap::new();
        for backend in &self.backends {
            if backend.kind == BackendKind::Api
                && self
                    .tunnel_relay(backend)?
                    .is_none_or(|(_, relay)| relay.uses_connect())
            {
                result.insert(backend.name.clone(), backend.upstream()?);
            }
        }
        Ok(result)
    }

    pub fn tunnel_relay<'a>(
        &'a self,
        backend: &'a Backend,
    ) -> Result<Option<(&'a str, &'a Backend)>> {
        let Some(name) = backend.relay_name() else {
            return Ok(None);
        };
        validate_backend_name(name)?;
        let relay = self
            .backend(name)
            .with_context(|| format!("unknown relay tunnel {name}"))?;
        ensure!(
            relay.kind == BackendKind::Relay,
            "tunnel {name} must reference a relay backend"
        );
        Ok(Some((name, relay)))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentMode {
    #[default]
    Host,
    Docker,
    Kubernetes,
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
            if let Some(spec) = resource.get_mut("spec").and_then(Value::as_object_mut) {
                if spec.get("commandRelayEndpoint").is_some_and(Value::is_null) {
                    spec.remove("commandRelayEndpoint");
                }
            }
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
        let mut manifest: Self = serde_json::from_value(data)?;
        let backends = &manifest.spec.backends;
        for tool in &mut manifest.spec.virtual_tools {
            apply_http_defaults(backends, &mut tool.pipeline);
        }
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn read(path: &Path) -> Result<Self> {
        let source =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let mut manifest =
            Self::parse(&source).with_context(|| format!("validate {}", path.display()))?;
        crate::openapi::resolve_manifest(
            &mut manifest,
            &crate::openapi::SchemaRoot(path.parent().context("manifest has no parent")?),
        )?;
        Ok(manifest)
    }

    pub(crate) fn from_stored(data: Value) -> Result<Self> {
        Self::from_resource(data)
    }

    pub fn matches_definition(&self, definition: &Self) -> Result<bool> {
        let mut current = serde_json::to_value(self)?;
        if definition.spec.needs_native_tools() {
            if let Some(spec) = current["spec"].as_object_mut() {
                spec.remove("resolvedNativeTools");
            }
        }
        Ok(current == serde_json::to_value(definition)?)
    }

    pub fn validate_resolved(&self) -> Result<()> {
        ensure!(
            !self.spec.needs_native_tools(),
            "native tools have not been resolved"
        );
        self.validate()
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(name) = &self.spec.secret_ref {
            validate_name(name).context("invalid spec.secretRef")?;
        }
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
        let mut backend_names = BTreeSet::new();
        ensure!(
            self.spec.backends.len() <= 128,
            "manifest supports at most 128 backends"
        );
        for reference in self
            .spec
            .backends
            .iter()
            .filter_map(|backend| backend.openapi_ref.as_deref())
            .chain(
                self.spec
                    .native_tool_groups
                    .iter()
                    .flatten()
                    .filter_map(|group| group.openapi_ref.as_deref()),
            )
        {
            crate::openapi::validate_reference(reference)?;
        }
        for backend in &self.spec.backends {
            let name = &backend.name;
            validate_backend_name(name)?;
            ensure!(backend_names.insert(name), "duplicate backend name {name}");
            ensure!(
                (backend.openapi.is_none() && backend.openapi_ref.is_none())
                    || backend.kind == BackendKind::Api,
                "OpenAPI schema requires API backend {name}"
            );
            ensure!(
                backend.openapi.is_none() || backend.openapi_ref.is_none(),
                "backend {name} must configure only one of openapi or openapi_ref"
            );
            if let Some(method) = &backend.method {
                reqwest::Method::from_bytes(method.as_bytes()).context("invalid api.method")?;
            }
            if let Some(path) = &backend.path {
                ensure!(
                    path.starts_with('/') && !path.starts_with("//"),
                    "api.path requires an origin-relative path"
                );
            }
            self.validate_backend(backend)
                .with_context(|| format!("backend {name}"))?;
        }
        acl::validate(&self.spec.sql_acls)?;
        let effective = self.spec.effective_upstreams()?;
        if let Some(expose) = &self.spec.expose {
            expose.validate()?;
        }
        for group in self.spec.native_tool_groups.iter().flatten() {
            ensure!(
                self.spec
                    .backend(&group.backend_ref)
                    .is_some_and(|backend| backend.kind == BackendKind::Api)
                    && effective.contains_key(&group.backend_ref),
                "nativeTools backend_ref {:?} must name an HTTP API backend",
                group.backend_ref
            );
            if let Some(expose) = &group.expose {
                expose.validate()?;
            }
        }
        for upstream in effective.values() {
            url(&upstream.endpoint)?;
            if upstream.auth.oidc.enabled {
                url(&upstream.auth.oidc.discovery_url)?;
                ensure!(
                    !upstream.auth.oidc.client_id.is_empty(),
                    "upstream OIDC requires a client_id"
                );
            }
        }
        let mut names = BTreeSet::new();
        for (tool, local_only, namespace) in self
            .spec
            .native_tools
            .iter()
            .map(|item| (&item.tool, false, None))
            .chain(self.spec.virtual_tools.iter().map(|item| {
                (
                    &item.tool,
                    item.contains_mcp_call(),
                    item.namespace.as_deref(),
                )
            }))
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
            if let Some(namespace) = namespace {
                validate_namespace(namespace, RELAY_NAMESPACE_SEPARATOR)?;
            }
            ensure!(
                names.insert((namespace, tool.name.as_str())),
                "duplicate published tool name {}",
                tool.name
            );
            ensure!(
                tool.input_schema.get("type").and_then(Value::as_str) == Some("object"),
                "tool {} input schema must be an object schema",
                tool.name
            );
            super::input_validator(&tool.input_schema, local_only)
                .with_context(|| format!("tool {}", tool.name))?;
        }
        for native in &self.spec.native_tools {
            ensure!(
                effective.contains_key(&native.backend_ref),
                "tool {} has an unknown HTTP backend {:?}",
                native.tool.name,
                native.backend_ref
            );
            reqwest::Method::from_bytes(native.method.as_bytes())?;
            ensure!(
                native.path.starts_with('/') && !native.path.starts_with("//"),
                "tool {} requires an origin-relative path",
                native.tool.name
            );
        }
        for virtual_tool in &self.spec.virtual_tools {
            if virtual_tool.contains_mcp_call() {
                ensure!(
                    virtual_tool.tool.input_schema["type"] == "object",
                    "MCP call input_schema must declare type: object"
                );
            }
            validate_pipeline(&self.spec, &virtual_tool.pipeline, true, 0)
                .with_context(|| format!("tool {}", virtual_tool.tool.name))?;
        }
        Ok(())
    }

    pub fn validate_routing(&self, separator: NamespaceSeparator) -> Result<()> {
        let separator = separator.as_str();
        for backend in &self.spec.backends {
            validate_namespace(&backend.name, separator)?;
            for hop in &backend.via {
                validate_namespace(hop, separator)?;
            }
        }
        let mut names: BTreeSet<_> = self
            .spec
            .native_tools
            .iter()
            .map(|tool| tool.tool.name.clone())
            .collect();
        for tool in &self.spec.virtual_tools {
            let mut pipeline = vec![tool.pipeline.as_slice()];
            while let Some(steps) = pipeline.pop() {
                for step in steps {
                    for hop in &step.spec.via {
                        validate_namespace(hop, separator)?;
                    }
                    if let Some(iteration) = &step.for_each {
                        pipeline.push(&iteration.before);
                    }
                }
            }
            let name = if let Some(namespace) = &tool.namespace {
                validate_namespace(namespace, separator)?;
                format!("{namespace}{separator}{}", tool.tool.name)
            } else {
                tool.tool.name.clone()
            };
            ensure!(
                names.insert(name.clone()),
                "duplicate published tool name {name}"
            );
        }
        Ok(())
    }
    fn validate_backend(&self, backend: &Backend) -> Result<()> {
        let dialect = (backend.kind == BackendKind::Database)
            .then(|| backend.database_dialect())
            .transpose()?;
        let database = dialect.is_some();
        ensure!(
            database
                || (backend.dialect.is_none()
                    && backend.database.is_none()
                    && backend.host.is_none()
                    && backend.port.is_none()
                    && backend.max_connections.is_none()
                    && backend.connect_timeout.is_none()
                    && backend.idle_timeout.is_none()),
            "database connection options require a database backend"
        );
        ensure!(
            backend.auth.is_none() || database == backend.database_auth().is_some(),
            "backend auth must match its kind"
        );
        if let Some(dialect) = dialect {
            dialect.validate(backend)?;
            ensure!(
                backend.enable_mcp_session_forward.is_none(),
                "database backend cannot forward MCP sessions"
            );
        }
        let is_relay = backend.kind == BackendKind::Relay;
        if is_relay {
            backend.relay_tunnel()?.validate()?;
            ensure!(
                backend.endpoint.is_empty() && backend.tls.is_none() && backend.via.is_empty(),
                "relay backends configure endpoint and TLS in tunnel"
            );
        } else {
            ensure!(
                backend
                    .tunnel
                    .as_ref()
                    .is_none_or(|tunnel| matches!(tunnel, super::BackendTunnel::Reference(_))),
                "command, API, and database tunnels must reference a relay backend"
            );
        }
        let relay = self.spec.tunnel_relay(backend)?;
        let connect = relay.is_some_and(|(_, peer)| peer.uses_connect());
        let file = relay.is_some() && !connect;
        if backend.kind == BackendKind::Api {
            if file {
                ensure!(
                    backend.tls.is_none(),
                    "FILE API target TLS belongs on the Relay Server"
                );
                if !backend.endpoint.is_empty() {
                    url(&backend.endpoint)?;
                }
                ensure!(
                    backend.openapi.is_none() && backend.openapi_ref.is_none(),
                    "FILE API backends forward MCP calls and cannot import OpenAPI"
                );
            } else {
                ensure!(
                    !backend.endpoint.is_empty(),
                    "api.endpoint is required for direct and CONNECT API backends"
                );
            }
        }
        if let (Some(dialect), Some(_)) = (dialect, relay) {
            ensure!(
                dialect != super::database::DatabaseDialect::BigQuery,
                "database relay requires a native TCP dialect"
            );
            ensure!(
                backend.via.is_empty(),
                "database relay uses one tunnel reference"
            );
        }
        if let Some(timeout) = &backend.timeout {
            ensure!(
                !humantime::parse_duration(timeout)?.is_zero(),
                "backend timeout must be positive"
            );
        }
        ensure!(
            backend.file_max_bytes != Some(0),
            "backend file_max_bytes must be positive"
        );
        ensure!(
            backend.kind == BackendKind::Command
                || (backend.permissions.is_none() && backend.file_max_bytes.is_none()),
            "permissions and file_max_bytes require a command backend"
        );
        ensure!(
            backend.kind == BackendKind::Api || backend.strip_meta.is_none(),
            "strip_meta requires an API backend"
        );
        if backend.kind == BackendKind::Command {
            ensure!(backend.tunnel.is_some(), "command backend requires tunnel");
            if relay.is_none() {
                ensure!(
                    backend.endpoint.is_empty() && backend.auth.is_none() && backend.tls.is_none(),
                    "local command cannot configure endpoint, auth or tls"
                );
                ensure!(
                    backend.permissions.is_some(),
                    "local command requires permissions"
                );
            } else {
                ensure!(
                    connect == !backend.endpoint.is_empty(),
                    "command endpoint is required for CONNECT and reserved for CONNECT"
                );
            }
            if let Some(permissions) = &backend.permissions {
                super::permissions::Permissions::new(permissions.clone().into())?;
            }
        }
        if !backend.via.is_empty() {
            let (name, _) = relay.context("backend via requires a relay transport")?;
            ensure!(
                !connect,
                "CONNECT uses the relay topology for additional hops"
            );
            validate_hops(name, &backend.via, RELAY_NAMESPACE_SEPARATOR)?;
        }
        if database {
            return Ok(());
        }
        let target = if !is_relay && !file && (backend.kind != BackendKind::Command || connect) {
            let endpoint = url(&backend.upstream()?.endpoint)?;
            ensure!(
                !connect || endpoint.scheme() == "https",
                "CONNECT requires an HTTPS target"
            );
            Some(endpoint)
        } else {
            None
        };
        if let Some(tls) = &backend.tls {
            let endpoint = target
                .as_ref()
                .context("backend TLS requires an endpoint")?;
            tls.validate(endpoint)?;
        }
        if let Some(auth) = backend.http_auth().filter(|auth| auth.oidc.enabled) {
            url(&auth.oidc.discovery_url)?;
            ensure!(
                !auth.oidc.client_id.is_empty(),
                "upstream OIDC requires a client_id"
            );
        }
        if file {
            ensure!(
                backend.http_auth().is_none_or(|auth| !auth.configured())
                    && backend.tls.as_ref().is_none_or(|tls| !tls.customized()),
                "RPC relay target TLS and credentials belong in relayer.backends; configure the channel on the relay backend"
            );
        }
        Ok(())
    }
}

fn apply_http_defaults(backends: &[Backend], steps: &mut [Step]) {
    for step in steps {
        if step.kind == StepKind::Call {
            let spec = &mut step.spec;
            if let Some(backend) = backends.iter().find(|backend| {
                backend.name == spec.backend_ref && backend.kind == BackendKind::Api
            }) {
                if spec.method.is_empty() && spec.tool.is_empty() && spec.args.is_null() {
                    if let Some(method) = &backend.method {
                        spec.method.clone_from(method);
                    }
                }
                if !spec.method.is_empty() && spec.path.is_empty() {
                    if let Some(path) = &backend.path {
                        spec.path.clone_from(path);
                    }
                }
            }
        }
        if let Some(iteration) = &mut step.for_each {
            apply_http_defaults(backends, &mut iteration.before);
        }
    }
}
