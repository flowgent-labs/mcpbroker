use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

#[cfg(windows)]
use std::collections::BTreeMap;

#[cfg(windows)]
use mcp_broker_common::model::rpc::RpcError;

#[cfg(windows)]
use super::{
    super::policy::{denied, invalid},
    registry,
};

#[cfg(windows)]
const LAUNCHER: &str = r#"
script=$("$1" -au -- "$2") || exit
shift 2
exec "$BASH" --noprofile --norc -- "$script" "$@"
"#;

#[cfg(windows)]
pub(super) fn prepare(
    target: &str,
    resolved: Option<&Path>,
    args: &mut Vec<String>,
    env: &mut BTreeMap<String, String>,
) -> Result<PathBuf, RpcError> {
    let paths = std::env::var_os("PATH")
        .map(|raw| std::env::split_paths(&raw).collect::<Vec<_>>())
        .unwrap_or_default();
    let script = launcher(target, resolved, &paths).ok_or_else(|| {
        if resolved.is_some() {
            denied("approved command has no Git Bash launcher in the selected installation")
        } else {
            invalid("approved Git Bash launcher was not found")
        }
    })?;
    let bin = msys_bin(&paths)
        .or_else(|| msys_bin(&registry::git_directories()))
        .ok_or_else(|| {
            invalid("Git for Windows Bash and cygpath were not found in PATH or the registry")
        })?;
    let mut shell_args = ["--noprofile", "--norc", "-c", LAUNCHER, "mcp-relay"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    shell_args.push(bin.join("cygpath.exe").to_string_lossy().replace('\\', "/"));
    shell_args.push(script.to_string_lossy().into_owned());
    shell_args.append(args);
    *args = shell_args;
    env.insert(
        "PATH".into(),
        format!(
            "{};{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    if std::env::var_os("HOME").is_none_or(|home| home.is_empty()) {
        if let Some(home) = std::env::home_dir() {
            env.insert("HOME".into(), home.to_string_lossy().into_owned());
        }
    }
    Ok(bin.join("bash.exe"))
}

fn msys_bin(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            let installed = dir.parent().map(|root| root.join("usr/bin"));
            std::iter::once(dir.clone()).chain(installed)
        })
        .find(|bin| {
            ["bash.exe", "cygpath.exe", "msys-2.0.dll"]
                .into_iter()
                .all(|file| bin.join(file).is_file())
        })
}

fn launcher(target: &str, resolved: Option<&Path>, paths: &[PathBuf]) -> Option<PathBuf> {
    let target = Path::new(target);
    if !bash_extension(target) {
        return None;
    }
    if target.is_absolute() {
        return is_launcher(target).then(|| target.to_owned());
    }
    let dirs = match resolved
        .filter(|path| path.is_absolute())
        .and_then(Path::parent)
    {
        Some(dir) => vec![dir],
        None => paths
            .iter()
            .map(PathBuf::as_path)
            .filter(|dir| dir.is_absolute())
            .collect(),
    };
    for dir in dirs {
        let path = dir.join(target);
        if is_launcher(&path) {
            return Some(path);
        }
        if path.extension().is_none() {
            let script = path.with_extension("sh");
            if is_launcher(&script) {
                return Some(script);
            }
        }
    }
    None
}

fn bash_extension(path: &Path) -> bool {
    path.extension()
        .is_none_or(|ext| ext.eq_ignore_ascii_case("sh") || ext.eq_ignore_ascii_case("bash"))
}

fn is_launcher(path: &Path) -> bool {
    if !path.is_file() || !bash_extension(path) {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mut first = String::new();
    if BufReader::new(file.take(512))
        .read_line(&mut first)
        .is_err()
    {
        return false;
    }
    let Some(shebang) = first.strip_prefix("#!") else {
        return path.extension().is_some();
    };
    let mut words = shebang.split_whitespace();
    let name = |word: &str| {
        word.rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let mut executable = words.next().map(name);
    if executable.as_deref() == Some("env") {
        executable = words
            .next()
            .filter(|word| *word != "-S")
            .or_else(|| words.next())
            .map(name);
    }
    matches!(executable.as_deref(), Some("sh" | "bash"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(dir: &Path, name: &str, contents: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn chooses_msys_bash_and_paired_launchers() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        fixture(base, "System32/bash.exe", "");
        fixture(base, "Git with spaces/bin/bash.exe", "");
        let bash = fixture(base, "Git with spaces/usr/bin/bash.exe", "");
        fixture(base, "Git with spaces/usr/bin/cygpath.exe", "");
        fixture(base, "Git with spaces/usr/bin/msys-2.0.dll", "");
        assert_eq!(
            msys_bin(&[base.join("System32"), base.join("Git with spaces/cmd")]).as_deref(),
            bash.parent()
        );

        let tools = base.join("Tool bin");
        let paired = fixture(&tools, "paired-tool", "#!/bin/sh\nprintf '%s\\n' \"$@\"\n");
        let batch = fixture(&tools, "paired-tool.cmd", "@exit /b 40\r\n");
        let shell = fixture(&tools, "shell-tool.sh", "#!/usr/bin/env -S bash -e\n");
        fixture(&tools, "batch-only.cmd", "@exit /b 40\r\n");
        fixture(&tools, "other-lang", "#!/usr/bin/env python3\n");
        let search = [tools];
        assert_eq!(launcher("paired-tool", Some(&batch), &search), Some(paired));
        assert_eq!(launcher("shell-tool", None, &search), Some(shell));
        assert!(launcher("paired-tool.cmd", Some(&batch), &search).is_none());
        assert!(launcher("other-lang", None, &search).is_none());
        assert!(launcher("batch-only", None, &search).is_none());
        assert!(launcher(
            "paired-tool",
            Some(&base.join("other/paired-tool.cmd")),
            &search
        )
        .is_none());
    }
}
