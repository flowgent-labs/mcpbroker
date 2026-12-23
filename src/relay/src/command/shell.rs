use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use mcp_broker_common::model::rpc::RpcError;
use serde_json::json;

use super::policy::{denied, invalid};

#[cfg(any(windows, test))]
mod git_bash;
#[cfg(windows)]
mod registry;

pub(super) fn basename(program: &str) -> &str {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    if cfg!(windows) && name.to_ascii_lowercase().ends_with(".exe") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

pub(super) fn is_shell(program: &str) -> bool {
    let lower = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    matches!(
        lower.trim_end_matches(".exe"),
        "sh" | "bash"
            | "dash"
            | "ash"
            | "zsh"
            | "ksh"
            | "fish"
            | "csh"
            | "tcsh"
            | "cmd"
            | "powershell"
            | "pwsh"
    )
}

pub(super) fn target<'a>(shell: &str, program: &'a str) -> &'a str {
    match (shell, program) {
        ("powershell", "echo") => "Write-Output",
        ("powershell", "ls") => "Get-ChildItem",
        ("powershell", "cat") => "Get-Content",
        ("powershell", "grep") => "Select-String",
        ("windos", "ls") => "dir",
        ("windos", "version") => "ver",
        _ => program,
    }
}

pub(super) fn find_program(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.is_absolute() {
        return usable(direct).then(|| direct.to_owned());
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            let path = dir.join(name);
            if cfg!(windows) && path.extension().is_none() {
                std::env::var("PATHEXT")
                    .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
                    .split(';')
                    .filter_map(|ext| ext.strip_prefix('.'))
                    .filter(|ext| !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
                    .map(|ext| path.with_extension(ext))
                    .collect()
            } else {
                vec![path]
            }
        })
        .find(|path| usable(path))
}

fn usable(path: &Path) -> bool {
    path.metadata().is_ok_and(|metadata| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        metadata.is_file()
    })
}

const POWERSHELL: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$request = ConvertFrom-Json $env:MCP_RELAY_COMMAND
Remove-Item Env:MCP_RELAY_COMMAND
$command = Get-Command -Name $request.command -CommandType Cmdlet
$arguments = @()
if ($null -ne $request.args) { $arguments = @($request.args) }
& $command @arguments
"#;

pub(super) fn prepare(
    shell: &str,
    target: &str,
    args: &mut Vec<String>,
    env: &mut BTreeMap<String, String>,
) -> Result<PathBuf, RpcError> {
    if shell == "windos" {
        if !cfg!(windows) {
            return Err(invalid("cmd requires a Windows host"));
        }
        if matches!(target.to_ascii_lowercase().as_str(), "dir" | "echo" | "ver") {
            return Err(denied("cmd built-ins require shell evaluation"));
        }
    }
    if shell == "powershell"
        && target.split_once('-').is_some_and(|(verb, noun)| {
            [verb, noun].iter().all(|part| {
                part.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && part.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        })
    {
        let binary = std::env::var_os("SystemRoot")
            .filter(|_| cfg!(windows))
            .map(PathBuf::from)
            .map(|root| root.join("System32/WindowsPowerShell/v1.0/powershell.exe"))
            .filter(|p| p.is_absolute() && usable(p))
            .or_else(|| find_program("pwsh"))
            .ok_or_else(|| invalid("PowerShell executable is unavailable"))?;
        env.insert(
            "MCP_RELAY_COMMAND".into(),
            json!({"command":target,"args":args}).to_string(),
        );
        *args = [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            POWERSHELL,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        return Ok(binary);
    }
    let program = find_program(target);
    #[cfg(windows)]
    {
        if let Some(native) = program.as_ref().filter(|path| ext_is(path, "exe")) {
            return Ok(native.clone());
        }
        if shell == "bash" {
            return git_bash::prepare(target, program.as_deref(), args, env);
        }
        return Err(invalid("allowlisted native executable was not found"));
    }
    #[cfg(not(windows))]
    program.ok_or_else(|| invalid("allowlisted executable was not found"))
}

#[cfg(windows)]
fn ext_is(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|actual| actual.to_str())
        .is_some_and(|actual| actual.eq_ignore_ascii_case(ext))
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use crate::command::process::Process;

    #[tokio::test]
    async fn windows_native_powershell_and_git_bash_preserve_arguments() {
        let project = tempfile::tempdir().unwrap();
        let script = project.path().join("tool with spaces.sh");
        std::fs::write(&script, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        let process = Process::new(
            project.path().to_owned(),
            std::time::Duration::from_secs(10),
        );
        let literal = r#"a b & c < d "quoted" $HOME"#;
        for (mode, executable, mut args, expected) in [
            (
                "windos",
                "where.exe".to_owned(),
                vec!["cmd.exe".into()],
                "cmd.exe",
            ),
            (
                "powershell",
                "echo".to_owned(),
                vec![literal.into()],
                literal,
            ),
            (
                "bash",
                script.to_string_lossy().into_owned(),
                vec![literal.into()],
                literal,
            ),
        ] {
            let mut env = BTreeMap::new();
            let executable = prepare(mode, target(mode, &executable), &mut args, &mut env).unwrap();
            let mut file = tokio::fs::File::from_std(tempfile::tempfile().unwrap());
            let (exit, timed_out, result) = process
                .execute(executable, &args, env, &[], &mut file, (4096, false))
                .await
                .unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                !timed_out && exit == 0 && stdout.contains(expected),
                "{mode}: {stdout}"
            );
        }
    }
}
