use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Result};
use mcpbroker_common::{
    config::{CommandConfig, CommandStdinPolicy},
    model::{
        command::decode_command_stdin,
        permissions::{denied, Permissions},
        rpc::RpcError,
    },
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    artifact::{self, Artifacts},
    policy::{invalid, normalize_shell, Policy},
    process::Process,
    shell, stdin,
};

pub(crate) struct Runner {
    policy: Policy,
    project: PathBuf,
    process: Process,
    artifacts: Artifacts,
    file_max_bytes: usize,
    stdin: BTreeMap<String, CommandStdinPolicy>,
}

#[derive(Deserialize)]
struct Params {
    shell: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    output: Option<Output>,
    #[serde(default)]
    stdin_base64: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Output {
    mode: String,
    stream: String,
    path: String,
    max_bytes: usize,
}

pub(crate) fn screen_remote(
    permissions: &Permissions,
    arguments: &Value,
    project: &Path,
) -> Result<(), RpcError> {
    let params =
        Params::deserialize(arguments).map_err(|_| invalid("invalid command arguments"))?;
    let mode = normalize_shell(&params.shell).ok_or_else(|| invalid("unknown shell"))?;
    let tool = match mode {
        "bash" => "Bash",
        "powershell" => "PowerShell",
        _ => "WinDOS",
    };
    let target = shell::target(mode, &params.command);
    permissions.authorize(
        tool,
        &[&params.command, target],
        shell::basename(target),
        &params.args,
        project,
    )?;
    if params.env.keys().any(|key| !permissions.allows_env(key)) {
        return Err(denied("command environment variable is not approved"));
    }
    Ok(())
}

impl Runner {
    pub(crate) fn new(
        settings: CommandConfig,
        project: PathBuf,
        artifacts: PathBuf,
        vm_artifacts: PathBuf,
    ) -> Result<Self> {
        ensure!(
            !settings.timeout.is_zero(),
            "command timeout must be positive"
        );
        let timeout = settings.timeout;
        let file_max_bytes = settings.file_max_bytes;
        let stdin = settings.stdin.clone();
        let policy = Policy::new(settings)?;
        Ok(Self {
            policy,
            project: project.clone(),
            process: Process::new(project, timeout),
            artifacts: Artifacts::new(artifacts, vm_artifacts),
            file_max_bytes,
            stdin,
        })
    }

    pub(crate) async fn run(
        &self,
        arguments: &Value,
        request_id: &Value,
    ) -> std::result::Result<Value, RpcError> {
        let mut params = Params::deserialize(arguments)
            .map_err(|_| invalid("shell and command are required; arguments must be strings"))?;
        params.shell = normalize_shell(&params.shell)
            .ok_or_else(|| invalid("unknown shell"))?
            .into();
        let output = params.output.take().unwrap_or_default();
        if !matches!(output.mode.as_str(), "" | "inline" | "file") {
            return Err(invalid("output.mode must be inline or file"));
        }
        let stdout_only = output.stream == "stdout" && output.mode == "file";
        if !output.stream.is_empty() && !stdout_only {
            return Err(invalid(
                "output.stream must be stdout and requires file mode",
            ));
        }
        if output.max_bytes > self.file_max_bytes {
            return Err(invalid("output.max_bytes exceeds the configured limit"));
        }
        let ext = artifact::extension(&output.path).ok_or_else(|| {
            invalid("output.path must be relative and use an alphanumeric extension")
        })?;
        let data = decode_command_stdin(&params.stdin_base64)
            .map_err(|error| invalid(error.to_string()))?;
        let (program, environment) = self.policy.authorize(
            &params.shell,
            &params.command,
            &mut params.args,
            &params.env,
            &self.project,
        )?;
        let data = stdin::authorize(
            data,
            self.stdin.get(&params.command),
            &program,
            &params.command,
            &params.args,
        )?;
        let filename = artifact::filename(Some(request_id), ext);
        let limit = if output.max_bytes == 0 {
            self.file_max_bytes
        } else {
            output.max_bytes
        };
        let execution = async {
            let mut artifact = self.artifacts.create(&filename).await?;
            tracing::info!(
                request_id = ?request_id, shell = params.shell, command = params.command,
                executable = %program.display(), argv = ?params.args, "start host command"
            );
            let (exit_code, timed_out, capture) = self.process
                .execute(program, &params.args, environment, &data, &mut artifact.file, (limit, stdout_only))
                .await?;
            let failure = if timed_out {
                Some(("command timed out", "timeout"))
            } else if stdout_only && exit_code != 0 {
                Some(("command failed; no artifact was published", "execution_failed"))
            } else if stdout_only && capture.truncated {
                Some(("command output exceeded max_bytes", "artifact_too_large"))
            } else {
                None
            };
            let mut result = json!({
                "exit_code": exit_code,
                "stdout": String::from_utf8_lossy(&capture.stdout),
                "stderr": String::from_utf8_lossy(&capture.stderr),
            });
            if output.mode != "file" && capture.inline_truncated {
                result["truncated"] = json!(true);
            }
            if !stdout_only || failure.is_none() {
                result["artifact"] = artifact.publish(&capture, stdout_only).await?;
            }
            tracing::info!(request_id = ?request_id, command = params.command, exit_code, "host command finished");
            tracing::debug!(request_id = ?request_id, stdout = ?result["stdout"], stderr = ?result["stderr"], "host command output");
            Ok::<_, anyhow::Error>((result, failure))
        }.await;
        let (mut result, failure) = execution.map_err(|error| {
            tracing::warn!(command = params.command, %error, "command runner failed");
            let reason =
                error
                    .downcast_ref::<std::io::Error>()
                    .map_or("execution_failed", |error| match error.kind() {
                        std::io::ErrorKind::NotFound => "command_not_found",
                        std::io::ErrorKind::PermissionDenied => "permission_denied",
                        _ => "execution_failed",
                    });
            RpcError::new(-32000, "command execution failed")
                .data(json!({"reason":reason,"exit_code":-1,"stdout":"","stderr":""}))
        })?;
        if let Some((message, reason)) = failure {
            result["reason"] = json!(reason);
            return Err(RpcError::new(-32000, message).data(result));
        }
        if output.mode == "file" {
            Ok(
                json!({"exit_code":result["exit_code"],"stderr":result["stderr"],"artifact":result["artifact"]}),
            )
        } else {
            Ok(result)
        }
    }
}
