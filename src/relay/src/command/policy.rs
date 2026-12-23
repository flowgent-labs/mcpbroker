use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use mcp_broker_common::{
    config::{CommandConfig, CommandPermissions, CommandRule},
    model::rpc::RpcError,
};
use serde_json::json;

use super::{arguments, permissions::Permissions, shell};

pub(super) struct Policy {
    rules: BTreeMap<String, CommandRule>,
    allowlist: BTreeMap<String, Vec<String>>,
    permissions: Option<Permissions>,
    allowed_flags: BTreeMap<String, Vec<String>>,
    executables: Option<Vec<String>>,
}

impl Policy {
    pub(super) fn new(settings: CommandConfig) -> Result<Self> {
        let mut rules = settings.rules;
        let allowlist = settings.allowlist;
        let executables = settings.allow_executables;
        if let Some(executables) = &executables {
            for name in executables {
                ensure!(
                    !name.is_empty()
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
                    "invalid permitted executable name"
                );
            }
        }
        let command_permissions = settings.permissions.or_else(|| {
            (rules.is_empty() && allowlist.is_empty())
                .then(|| executables.as_ref())
                .flatten()
                .map(|names| CommandPermissions::for_executables(names))
        });
        let permissions = command_permissions.map(Permissions::new).transpose()?;
        ensure!(
            permissions.is_none() || rules.is_empty() && allowlist.is_empty(),
            "choose command permissions or the existing rules and allowlist"
        );
        for (name, rule) in &mut rules {
            ensure!(
                rule.program.is_absolute(),
                "command rule {name} requires an absolute executable path"
            );
            rule.program = rule
                .program
                .canonicalize()
                .with_context(|| format!("resolve command rule {name}"))?;
            ensure!(
                rule.program.is_file(),
                "command rule {name} requires a regular executable"
            );
        }
        Ok(Self {
            rules,
            allowlist,
            permissions,
            allowed_flags: settings.allowed_flags,
            executables,
        })
    }

    pub(super) fn authorize(
        &self,
        shell: &str,
        command: &str,
        args: &mut Vec<String>,
        requested_env: &BTreeMap<String, String>,
        project: &Path,
    ) -> Result<(PathBuf, BTreeMap<String, String>), RpcError> {
        arguments::validate(args)?;
        if self.executables.as_ref().is_some_and(|names| {
            let executable = shell::basename(shell::target(shell, command));
            !names
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(executable))
        }) {
            return Err(denied("command is outside the executable allowlist"));
        }
        if let Some(permissions) = &self.permissions {
            return self.authorize_settings(
                permissions,
                shell,
                command,
                args,
                requested_env,
                project,
            );
        }
        for arg in args.iter_mut() {
            *arg = expand(arg).map_err(|error| invalid(error.to_string()))?;
        }
        arguments::validate(args)?;
        let mut environment = BTreeMap::new();
        for (key, value) in requested_env {
            let expected = std::env::var(format!("MCP_RELAY_COMMAND_ENV_{key}")).ok();
            let value = expand(value).map_err(|error| invalid(error.to_string()))?;
            if expected.as_deref() != Some(value.as_str()) {
                return Err(denied("command environment variable is not approved"));
            }
            environment.insert(key.clone(), value);
        }
        let program = self.program(shell, command, args, &mut environment)?;
        Ok((program, environment))
    }

    fn authorize_settings(
        &self,
        permissions: &Permissions,
        mode: &str,
        command: &str,
        args: &mut Vec<String>,
        requested_env: &BTreeMap<String, String>,
        project: &Path,
    ) -> Result<(PathBuf, BTreeMap<String, String>), RpcError> {
        if command.is_empty()
            || command.chars().any(char::is_control)
            || shell::is_shell(command)
            || !Path::new(command).is_absolute()
                && !command
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err(denied("command is not an approved executable"));
        }
        let target = shell::target(mode, command);
        let basename = shell::basename(target).to_ascii_lowercase();
        let tool = match mode {
            "bash" => "Bash",
            "powershell" => "PowerShell",
            "windos" => "WinDOS",
            _ => return Err(invalid("unknown shell")),
        };
        permissions.authorize(
            tool,
            &[command, target],
            shell::basename(target),
            args,
            project,
        )?;
        arguments::authorize(&basename, args, self.allowed_flags.get(&basename))?;
        let mut environment = BTreeMap::new();
        if basename == "kubectl" {
            if let Some(value) = host_env("KUBECONFIG") {
                environment.insert("KUBECONFIG".into(), value);
            }
        }
        let mut requested_keys = BTreeSet::new();
        for (key, raw) in requested_env {
            let key = if cfg!(windows) {
                key.to_ascii_uppercase()
            } else {
                key.clone()
            };
            if !permissions.allows_env(&key) || !requested_keys.insert(key.clone()) {
                return Err(denied(
                    "command environment variable is invalid, duplicated or not approved",
                ));
            }
            let value = expand(raw).map_err(|_| denied("command environment value is invalid"))?;
            let pin = host_env(&format!("MCP_RELAY_COMMAND_ENV_{key}")).or_else(|| {
                (key == "KUBECONFIG")
                    .then(|| host_env("KUBECONFIG"))
                    .flatten()
            });
            if key == "KUBECONFIG" && pin.as_deref().is_none_or(str::is_empty)
                || pin.is_some_and(|pin| pin != value)
                || value.contains('\0')
            {
                return Err(denied("command environment value is not approved"));
            }
            // The map may already contain the inherited KUBECONFIG.
            environment.insert(key, value);
        }
        let program = shell::prepare(mode, target, args, &mut environment)?;
        if mode != "powershell"
            && !cfg!(windows)
            && program
                .canonicalize()
                .ok()
                .is_some_and(|path| shell::is_shell(&path.to_string_lossy()))
        {
            return Err(denied("command resolves to a shell executable"));
        }
        Ok((program, environment))
    }

    fn program(
        &self,
        shell: &str,
        command: &str,
        args: &[String],
        environment: &mut BTreeMap<String, String>,
    ) -> Result<PathBuf, RpcError> {
        if let Some(rule) = self.rules.get(command) {
            let read = rule.argv.iter().any(|pattern| matches_argv(pattern, args));
            let write = rule
                .write_argv
                .iter()
                .any(|pattern| matches_argv(pattern, args));
            if normalize_shell(&rule.shell) != Some(shell)
                || (write && !rule.allow_write)
                || (!read && !write)
            {
                return Err(denied("command arguments are not allowlisted"));
            }
            environment.extend(rule.env.clone());
            return Ok(rule.program.clone());
        }
        if !command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            || matches!(
                command.to_ascii_lowercase().as_str(),
                "kubectl" | "kubectl.exe" | "gcloud" | "gcloud.exe"
            )
            || !self
                .allowlist
                .get(shell)
                .is_some_and(|commands| commands.iter().any(|allowed| allowed == command))
        {
            return Err(denied("command is not allowlisted"));
        }
        shell::find_program(command).ok_or_else(|| invalid("allowlisted executable was not found"))
    }
}

fn matches_argv(pattern: &[String], args: &[String]) -> bool {
    pattern.len() == args.len()
        && pattern.iter().zip(args).all(|(pattern, arg)| {
            let Some((prefix, suffix)) = pattern.split_once('*') else {
                return pattern == arg;
            };
            arg.strip_prefix(prefix)
                .and_then(|part| part.strip_suffix(suffix))
                .is_some_and(|part| {
                    !part.is_empty()
                        && part.len() <= 253
                        && part.as_bytes()[0].is_ascii_alphanumeric()
                        && part
                            .as_bytes()
                            .last()
                            .is_some_and(u8::is_ascii_alphanumeric)
                        && part
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                })
        })
}

pub(super) fn normalize_shell(shell: &str) -> Option<&str> {
    match shell {
        "bash" | "sh" => Some("bash"),
        "powershell" | "pwsh" => Some("powershell"),
        "windos" | "windows" | "cmd" | "cmd.exe" => Some("windos"),
        _ => None,
    }
}

fn host_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn expand(input: &str) -> Result<String> {
    let mut output = String::new();
    let mut rest = input;
    while let Some((prefix, suffix)) = rest.split_once('$') {
        output.push_str(prefix);
        if let Some(tail) = suffix.strip_prefix('$') {
            output.push('$');
            rest = tail;
            continue;
        }
        let (key, tail) = if let Some(suffix) = suffix.strip_prefix('{') {
            suffix
                .split_once('}')
                .context("invalid environment variable reference")?
        } else {
            let len = suffix
                .bytes()
                .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                .count();
            if len == 0 {
                output.push('$');
                rest = suffix;
                continue;
            }
            suffix.split_at(len)
        };
        ensure!(
            !key.is_empty()
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "invalid environment variable name"
        );
        let key = if cfg!(windows) {
            key.to_ascii_uppercase()
        } else {
            key.to_owned()
        };
        ensure!(
            !key.to_ascii_uppercase().starts_with("MCP_RELAY_"),
            "reserved command variable"
        );
        let value = if key == "HOME" {
            std::env::home_dir().map(|path| path.to_string_lossy().into_owned())
        } else {
            host_env(&format!("MCP_RELAY_COMMAND_ENV_{key}"))
        };
        output.push_str(&value.with_context(|| format!("command variable {key} is unavailable"))?);
        rest = tail;
    }
    output.push_str(rest);
    Ok(output)
}

pub(super) fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(-32602, message)
}
pub(super) fn denied(message: &str) -> RpcError {
    RpcError::new(-32000, message)
        .data(json!({"reason":"permission_denied","exit_code":-1,"stdout":"","stderr":""}))
}
