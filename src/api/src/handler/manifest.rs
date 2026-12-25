use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    config::{AuthConfig, Config, Performance, ServerMode},
    model::{
        url, validate_name, BackendKind, DeploymentMode, Manifest, ManifestSpec, Metadata,
        Upstream, UpstreamAuth, API_VERSION, DESCRIPTION_ANNOTATION, KIND,
    },
};
use serde::Deserialize;
use serde_json::Value;

use crate::openapi;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ImportRequest {
    name: String,
    #[serde(default)]
    description: String,
    openapi: String,
    endpoint: Option<String>,
    #[serde(default)]
    upstream_auth: UpstreamAuth,
    auth: Option<AuthConfig>,
    #[serde(default)]
    performance: Performance,
    #[serde(default)]
    deployment: DeploymentMode,
}

pub(super) fn parse(content: &str, bytes: &[u8]) -> Result<Manifest> {
    if content.starts_with("application/yaml") || content.starts_with("text/yaml") {
        Manifest::parse(std::str::from_utf8(bytes)?)
    } else {
        let data: Value = serde_json::from_slice(bytes)?;
        if data.get("apiVersion").is_some() {
            Manifest::from_resource(data)
        } else {
            from_openapi(serde_json::from_value(data)?)
        }
    }
}

pub(super) fn from_openapi(request: ImportRequest) -> Result<Manifest> {
    validate_name(&request.name)?;
    let imported =
        openapi::import(&request.openapi, request.endpoint.as_deref()).context("import OpenAPI")?;
    let description = if request.description.is_empty() {
        imported.description
    } else {
        request.description
    };
    let manifest = Manifest {
        api_version: API_VERSION.into(),
        kind: KIND.into(),
        metadata: Metadata {
            name: request.name,
            namespace: None,
            annotations: (!description.is_empty())
                .then_some((DESCRIPTION_ANNOTATION.to_owned(), description))
                .into_iter()
                .collect(),
            labels: Default::default(),
        },
        spec: ManifestSpec {
            deployment: request.deployment,
            auth: request.auth,
            performance: request.performance,
            upstream: [(
                "default".into(),
                Upstream {
                    endpoint: imported.endpoint,
                    enable_mcp_session_forward: true,
                    auth: request.upstream_auth,
                },
            )]
            .into(),
            native_tools: imported.tools,
            ..ManifestSpec::default()
        },
    };
    manifest.validate()?;
    Ok(manifest)
}

pub(super) fn validate(config: &Config, manifest: &Manifest) -> Result<()> {
    let cfg = &config.broker;
    ensure!(
        cfg.deploy.allowed_modes.contains(&manifest.spec.deployment),
        "deployment mode is disabled on this control plane"
    );
    if cfg.settings.mode == ServerMode::Online || !cfg.allowed_upstream_hosts.is_empty() {
        let check = |endpoint: &str| -> Result<()> {
            let endpoint = url(endpoint)?;
            ensure!(
                endpoint.host_str().is_some_and(|host| cfg
                    .allowed_upstream_hosts
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(host))),
                "upstream host is not allowed: {}",
                endpoint.host_str().unwrap_or_default()
            );
            Ok(())
        };
        let mut upstreams: Vec<_> = manifest.spec.effective_upstreams()?.into_values().collect();
        for (name, backend) in &manifest.spec.backends {
            if backend.kind != BackendKind::Command {
                continue;
            }
            if backend.endpoint.is_empty() {
                ensure!(
                    cfg.settings.mode == ServerMode::Local,
                    "local command backends require local mode"
                );
            } else {
                upstreams.push(manifest.spec.resolve_command_backend(name)?);
            }
        }
        for upstream in &upstreams {
            check(&upstream.endpoint)?;
            let auth = &upstream.auth;
            if auth.oidc.enabled {
                check(&auth.oidc.discovery_url)?;
            }
            for file in [
                &auth.oidc.client_secret_file,
                &auth.static_auth.web_token_file,
                &auth.static_auth.cookie_token_file,
            ] {
                ensure!(file.is_none(), "online manifests must reference approved environment variables for credentials");
            }
            for env in [
                &auth.oidc.client_secret_env,
                &auth.env,
                &auth.static_auth.web_token_env,
                &auth.static_auth.cookie_token_env,
            ]
            .into_iter()
            .flatten()
            {
                ensure!(
                    config.secret.workload_env.contains(env),
                    "credential environment variable {env} is not approved"
                );
            }
        }
        if let Some(auth) = &manifest.spec.auth {
            if auth.oidc.enabled {
                check(&auth.oidc.discovery_url)?;
            }
        }
    }
    Ok(())
}
