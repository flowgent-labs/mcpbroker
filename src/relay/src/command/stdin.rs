use std::path::Path;

use anyhow::{ensure, Context, Result};
use mcp_broker_common::{
    config::CommandStdinPolicy,
    model::{rpc::RpcError, validate_name},
};
use serde::Deserialize;
use serde_json::Value;

use super::{
    policy::{denied, invalid},
    shell::basename,
};

pub(super) fn authorize(
    data: Vec<u8>,
    policy: Option<&CommandStdinPolicy>,
    program: &Path,
    command: &str,
    args: &[String],
) -> Result<Vec<u8>, RpcError> {
    let kubectl = [command, &program.to_string_lossy()].iter().any(|name| {
        basename(name)
            .trim_end_matches(".exe")
            .eq_ignore_ascii_case("kubectl")
    });
    if data.is_empty() {
        if kubectl && reads_manifest_stdin(args) {
            return Err(invalid("a FlinkDeployment manifest is required on stdin"));
        }
        return Ok(data);
    }
    match policy {
        Some(CommandStdinPolicy::Raw) if !kubectl => Ok(data),
        Some(CommandStdinPolicy::FlinkDeployment { namespace }) => {
            flink_manifest(&data, namespace, args)
                .map_err(|error| denied(&format!("FlinkDeployment stdin refused: {error}")))
        }
        _ => Err(denied("stdin is not approved for this command")),
    }
}

fn reads_manifest_stdin(args: &[String]) -> bool {
    args.windows(2)
        .any(|pair| matches!(pair[0].as_str(), "-f" | "--filename") && pair[1] == "-")
        || args
            .iter()
            .any(|arg| matches!(arg.as_str(), "-f=-" | "--filename=-"))
}

fn flink_manifest(data: &[u8], namespace: &str, args: &[String]) -> Result<Vec<u8>> {
    validate_name(namespace)?;
    let ns_arg = format!("--namespace={namespace}");
    let tail = args
        .strip_prefix(&[ns_arg])
        .context("command must select the approved namespace")?;
    let tail = if tail.first().is_some_and(|arg| {
        matches!(
            arg.as_str(),
            "--request-timeout=25s" | "--request-timeout=15s"
        )
    }) {
        &tail[1..]
    } else {
        tail
    };
    let tail: Vec<_> = tail.iter().map(String::as_str).collect();
    ensure!(
        matches!(
            tail.as_slice(),
            ["apply", "-f", "-"] | ["create", "-f", "-", "--dry-run=client", "-o", "json"]
        ),
        "command must dry-run or apply one manifest from stdin"
    );

    let mut documents = serde_yaml::Deserializer::from_slice(data);
    let doc = documents.next().context("manifest is empty")?;
    let mut resource = serde_yaml::Value::deserialize(doc)
        .map_err(|_| anyhow::anyhow!("invalid manifest YAML"))?;
    ensure!(documents.next().is_none(), "expected one manifest document");
    resource
        .apply_merge()
        .map_err(|_| anyhow::anyhow!("invalid manifest YAML merge"))?;
    let mut resource = serde_json::to_value(resource)
        .map_err(|_| anyhow::anyhow!("manifest must be JSON-compatible"))?;
    ensure!(
        resource["kind"] == "FlinkDeployment"
            && resource["apiVersion"].as_str().is_some_and(|api| {
                api.strip_prefix("flink.apache.org/")
                    .is_some_and(|version| {
                        !version.is_empty()
                            && version.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    })
            })
            && resource["spec"]["job"].is_object(),
        "expected an application-mode FlinkDeployment"
    );
    let metadata = resource
        .get_mut("metadata")
        .and_then(Value::as_object_mut)
        .context("manifest metadata is required")?;
    let name = metadata
        .get("name")
        .and_then(Value::as_str)
        .context("manifest name is required")?;
    ensure!(
        name.len() <= 253 && name.split('.').all(|label| validate_name(label).is_ok()),
        "invalid manifest name"
    );
    if let Some(value) = metadata.get("namespace") {
        ensure!(
            value.as_str() == Some(namespace),
            "manifest namespace differs from the approved namespace"
        );
    } else {
        metadata.insert("namespace".into(), namespace.into());
    }

    // Pass the parsed object so the approved document and kubectl see the same resource.
    Ok(serde_json::to_vec(&resource)?)
}
