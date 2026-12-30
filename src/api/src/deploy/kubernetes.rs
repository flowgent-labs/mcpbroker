use std::time::Duration;

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine};
use kube::{
    api::{
        ApiResource, DeleteParams, DynamicObject, GroupVersionKind, Patch, PatchParams,
        PropagationPolicy,
    },
    Api, Client, ResourceExt,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use mcpbroker_common::{
    config::{Config, DeployConfig},
    model::{url, validate_name, Manifest},
};

use super::{render, timeout, BrokerDeployer};

#[derive(Default)]
pub struct EnvoyKubernetesBrokerDeployer;

struct Resource {
    group: &'static str,
    version: &'static str,
    kind: &'static str,
    plural: &'static str,
}

const DEPLOYMENT: Resource = Resource {
    group: "apps",
    version: "v1",
    kind: "Deployment",
    plural: "deployments",
};
const SERVICE: Resource = Resource {
    group: "",
    version: "v1",
    kind: "Service",
    plural: "services",
};
const SECRET: Resource = Resource {
    group: "",
    version: "v1",
    kind: "Secret",
    plural: "secrets",
};
const ROUTE: Resource = Resource {
    group: "gateway.networking.k8s.io",
    version: "v1",
    kind: "HTTPRoute",
    plural: "httproutes",
};

impl Resource {
    fn api(&self, client: &Client, namespace: &str) -> Api<DynamicObject> {
        let gvk = GroupVersionKind::gvk(self.group, self.version, self.kind);
        Api::namespaced_with(
            client.clone(),
            namespace,
            &ApiResource::from_gvk_with_plural(&gvk, self.plural),
        )
    }

    fn object(&self, name: &str, vms: &str, body: Value) -> Value {
        let version = if self.group.is_empty() {
            self.version.into()
        } else {
            format!("{}/{}", self.group, self.version)
        };
        let mut object = json!({"apiVersion":version,"kind":self.kind,"metadata":{"name":name,"labels":labels(vms)}});
        if let Some(fields) = body.as_object() {
            for (key, value) in fields {
                object[key] = value.clone();
            }
        }
        object
    }
}

#[async_trait]
impl BrokerDeployer for EnvoyKubernetesBrokerDeployer {
    async fn running(&self, name: &str, config: &Config) -> Result<bool> {
        let client = Client::try_default().await?;
        let settings = &config.broker.deploy;
        let found = DEPLOYMENT
            .api(&client, &settings.namespace)
            .get_opt(&workload_name(name, settings)?)
            .await?;
        if let Some(found) = found {
            check_owner(&found, name)?;
            return Ok(found.data["status"]["availableReplicas"]
                .as_u64()
                .unwrap_or(0)
                > 0);
        }
        Ok(false)
    }

    async fn start(
        &self,
        manifest: &Manifest,
        config: &Config,
        secret: Option<&super::SecretMount>,
    ) -> Result<String> {
        let client = Client::try_default().await?;
        let settings = &config.broker.deploy;
        ensure!(
            (1..=i32::MAX as usize).contains(&config.broker.deployment.replica_count),
            "invalid broker.deployment.replica_count"
        );
        let vms = &manifest.metadata.name;
        let workload = workload_name(vms, settings)?;
        let service = service_name(&workload);
        let files = format!("{workload}-files");
        let credentials = format!("{workload}-credentials");
        let port = settings
            .gateway_port
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        let gateway_enabled = !settings.gateway_hostname.is_empty();
        let endpoint = if gateway_enabled {
            format!(
                "{}://{}{port}/mcp/{vms}",
                settings.gateway_scheme, settings.gateway_hostname
            )
        } else {
            format!(
                "http://{service}.{}.svc:{}/mcp",
                settings.namespace, settings.container_port
            )
        };
        url(&endpoint)?;
        let mgmt = &config.mgmt;
        ensure!(
            !mgmt.enabled || mgmt.port != settings.container_port,
            "management and MCP ports must differ"
        );
        let (rendered, manifest) = render(
            manifest,
            config,
            settings.container_port,
            false,
            Some(&endpoint),
        )?;
        let selector = labels(vms);
        let mut container_ports =
            vec![json!({"name":"mcp","containerPort":settings.container_port})];
        let mut service_ports =
            vec![json!({"name":"mcp","port":settings.container_port,"targetPort":"mcp"})];
        if mgmt.enabled {
            container_ports.push(json!({"name":"mgmt","containerPort":mgmt.port}));
            service_ports.push(json!({"name":"mgmt","port":mgmt.port,"targetPort":"mgmt"}));
        }
        let mut service_object = SERVICE.object(
            &service,
            vms,
            json!({"spec":{"selector":selector,"ports":service_ports}}),
        );
        if mgmt.enabled && mgmt.metrics.enabled {
            service_object["metadata"]["labels"]["mcpbroker.io/metrics"] = json!("true");
        }
        let mut env_from = Vec::new();
        if !settings.workload_secret_name.is_empty() {
            env_from.push(json!({"secretRef":{"name":settings.workload_secret_name}}));
        }
        let mut volumes = vec![json!({"name":"instance","secret":{"secretName":files}})];
        let mut mounts =
            vec![json!({"name":"instance","mountPath":"/etc/mcpbroker-instance","readOnly":true})];
        let mut resources = Vec::new();
        if let Some(secret) = secret {
            resources.push((&SECRET, credentials.as_str(), SECRET.object(
                &credentials, vms, json!({"type":"Opaque","data":{"credentials.env":STANDARD.encode(&secret.contents)}}),
            )));
            volumes.push(
                json!({"name":"credentials","secret":{"secretName":credentials,
                "items":[{"key":"credentials.env","path":"credentials.env"}]}}),
            );
            mounts.push(json!({"name":"credentials","mountPath":secret.path,"subPath":"credentials.env","readOnly":true}));
        }
        resources.extend([
            (&SECRET, files.as_str(), SECRET.object(&files, vms, json!({"type":"Opaque","data":{"config.yaml":STANDARD.encode(rendered),"manifest.yaml":STANDARD.encode(manifest)}}))),
            (&DEPLOYMENT, workload.as_str(), DEPLOYMENT.object(&workload, vms, json!({
                "spec":{"replicas":config.broker.deployment.replica_count,"selector":{"matchLabels":selector},"template":{"metadata":{"labels":selector},"spec":{
                    "automountServiceAccountToken":false,
                    "containers":[{"name":"broker","image":settings.image,"imagePullPolicy":"IfNotPresent",
                        "command":["mcpbroker"],"args":["--config","/etc/mcpbroker-instance/config.yaml","broker","--manifest","/etc/mcpbroker-instance/manifest.yaml"],"envFrom":env_from,
                        "ports":container_ports,
                        "readinessProbe":{"httpGet":{"path":"/healthz","port":"mcp"}},
                        "volumeMounts":mounts}],
                    "volumes":volumes
                }}}
            }))),
            (&SERVICE, service.as_str(), service_object),
        ]);
        if gateway_enabled {
            let mut parent = json!({"name":settings.gateway_name});
            if let Some(namespace) = &settings.gateway_namespace {
                parent["namespace"] = json!(namespace);
            }
            if let Some(section) = &settings.gateway_section_name {
                parent["sectionName"] = json!(section);
            }
            let mut rules = vec![
                route_rule(
                    &format!("/mcp/{vms}"),
                    "/mcp",
                    &service,
                    settings.container_port,
                ),
                route_rule(
                    &format!("/.well-known/oauth-protected-resource/mcp/{vms}"),
                    "/.well-known/oauth-protected-resource/mcp",
                    &service,
                    settings.container_port,
                ),
            ];
            if config.broker.tfs.is_some() {
                rules.push(json!({
                    "matches":[{"path":{"type":"PathPrefix","value":format!("/mcp/{vms}/_/tfs")}}],
                    "filters":[{"type":"URLRewrite","urlRewrite":{"path":{"type":"ReplacePrefixMatch","replacePrefixMatch":"/mcp/_/tfs"}}}],
                    "backendRefs":[{"name":service,"port":settings.container_port}]
                }));
            }
            resources.push((&ROUTE, workload.as_str(), ROUTE.object(&workload, vms, json!({
                "spec":{"parentRefs":[parent],"hostnames":[settings.gateway_hostname],"rules":rules}
            }))));
        }
        for (resource, name, object) in resources {
            let api = resource.api(&client, &settings.namespace);
            if let Some(existing) = api.get_opt(name).await? {
                check_owner(&existing, vms)?;
            }
            api.patch(
                name,
                &PatchParams::apply("mcpbroker"),
                &Patch::Apply(&object),
            )
            .await
            .with_context(|| format!("apply {} {name}", resource.kind))?;
        }
        let deployments = DEPLOYMENT.api(&client, &settings.namespace);
        let routes = gateway_enabled.then(|| ROUTE.api(&client, &settings.namespace));
        tokio::time::timeout(timeout(config), async {
            loop {
                let deployment = deployments.get(&workload).await?;
                let available = deployment.data["status"]["availableReplicas"]
                    .as_u64()
                    .unwrap_or(0)
                    > 0;
                let accepted = match &routes {
                    Some(routes) => route_accepted(&routes.get(&workload).await?, settings),
                    None => true,
                };
                if available && accepted {
                    break Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
        .await
        .context("Kubernetes workload did not become ready")??;
        Ok(endpoint)
    }

    async fn stop(&self, name: &str, config: &Config) -> Result<()> {
        let client = Client::try_default().await?;
        let settings = &config.broker.deploy;
        let namespace = &settings.namespace;
        let workload = workload_name(name, settings)?;
        let service = service_name(&workload);
        let files = format!("{workload}-files");
        let credentials = format!("{workload}-credentials");
        for (resource, resource_name) in [
            (&ROUTE, &workload),
            (&SERVICE, &service),
            (&DEPLOYMENT, &workload),
            (&SECRET, &files),
            (&SECRET, &credentials),
        ] {
            let api = resource.api(&client, namespace);
            if let Some(existing) = api.get_opt(resource_name).await? {
                check_owner(&existing, name)?;
                let parameters = DeleteParams {
                    propagation_policy: Some(PropagationPolicy::Foreground),
                    preconditions: Some(kube::api::Preconditions {
                        uid: existing.metadata.uid.clone(),
                        resource_version: None,
                    }),
                    ..Default::default()
                };
                api.delete(resource_name, &parameters).await?;
                tokio::time::timeout(timeout(config), async {
                    while api.get_opt(resource_name).await?.is_some() {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    Ok::<_, kube::Error>(())
                })
                .await
                .with_context(|| format!("delete {} {resource_name} timed out", resource.kind))??;
            }
        }
        Ok(())
    }
}

pub(super) fn workload_name(name: &str, settings: &DeployConfig) -> Result<String> {
    let prefix = &settings.kubernetes_workload_prefix;
    validate_name(prefix).context("invalid broker.deploy.kubernetes_workload_prefix")?;
    ensure!(
        prefix.as_bytes()[0].is_ascii_lowercase(),
        "Kubernetes workload prefix must start with a letter"
    );
    Ok(format!("{prefix}-{name}"))
}

fn route_accepted(route: &DynamicObject, settings: &DeployConfig) -> bool {
    route.data["status"]["parents"]
        .as_array()
        .is_some_and(|parents| {
            parents.iter().any(|reported| {
                let matches_parent = reported["parentRef"]["name"] == settings.gateway_name
                    && reported["parentRef"]["namespace"]
                        .as_str()
                        .unwrap_or(&settings.namespace)
                        == settings
                            .gateway_namespace
                            .as_deref()
                            .unwrap_or(&settings.namespace);
                let condition = |kind: &str| {
                    reported["conditions"].as_array().is_some_and(|conditions| {
                        conditions
                            .iter()
                            .any(|entry| entry["type"] == kind && entry["status"] == "True")
                    })
                };
                matches_parent && condition("Accepted") && condition("ResolvedRefs")
            })
        })
}

fn route_rule(public_path: &str, broker_path: &str, service: &str, port: u16) -> Value {
    json!({
        "matches":[{"path":{"type":"Exact","value":public_path}}],
        "filters":[{"type":"URLRewrite","urlRewrite":{"path":{"type":"ReplaceFullPath","replaceFullPath":broker_path}}}],
        "backendRefs":[{"name":service,"port":port}]
    })
}

fn service_name(workload: &str) -> String {
    if workload.len() <= 63 {
        return workload.into();
    }
    let hash: String = Sha256::digest(workload.as_bytes())[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}-{hash}", workload[..54].trim_end_matches('-'))
}

fn labels(name: &str) -> Value {
    json!({"app.kubernetes.io/name":"mcpbroker","mcpbroker/virtual-server":name})
}

fn check_owner(resource: &DynamicObject, vms: &str) -> Result<()> {
    ensure!(
        resource
            .labels()
            .get("app.kubernetes.io/name")
            .is_some_and(|value| value == "mcpbroker")
            && resource
                .labels()
                .get("mcpbroker/virtual-server")
                .is_some_and(|value| value == vms),
        "{} is already owned by another workload",
        resource.name_any()
    );
    Ok(())
}
