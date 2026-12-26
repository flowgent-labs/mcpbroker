use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};

pub const COMMAND_STDIN_MAX_BYTES: usize = 64 * 1024;
pub const COMMAND_STDIN_MAX_ENCODED_BYTES: usize = COMMAND_STDIN_MAX_BYTES.div_ceil(3) * 4;

pub fn decode_command_stdin(encoded: &str) -> Result<Vec<u8>> {
    ensure!(
        encoded.len() <= COMMAND_STDIN_MAX_ENCODED_BYTES && !encoded.contains(['\r', '\n']),
        "stdin_base64 must be single-line standard Base64 for at most 64 KiB"
    );
    let bytes = STANDARD
        .decode(encoded)
        .context("stdin_base64 is invalid")?;
    ensure!(
        bytes.len() <= COMMAND_STDIN_MAX_BYTES,
        "decoded stdin exceeds 64 KiB"
    );
    Ok(bytes)
}

pub(super) fn validate_subcommands(command: &str, args: &serde_json::Value) -> Result<()> {
    let name = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command)
        .to_ascii_lowercase();
    let name = name.trim_end_matches(".exe");
    if !matches!(name, "kubectl" | "gcloud" | "egctl") || args.is_null() {
        return Ok(());
    }
    let args = args.as_array().context("commands require an argv array")?;
    let mut remaining = 1;
    let mut subcommand = None;
    for (index, arg) in args.iter().enumerate() {
        let arg = arg
            .as_str()
            .context("command argv elements must be strings")?;
        if arg == "--" {
            ensure!(
                remaining == 0 || args.get(index + 1).is_none(),
                "place '--' after the static subcommand"
            );
            if name == "kubectl" && matches!(subcommand, Some("exec" | "debug")) {
                if let Some(child) = args.get(index + 1).and_then(|value| value.as_str()) {
                    let executable = child
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(child)
                        .to_ascii_lowercase();
                    ensure!(
                        !dynamic(child)
                            && !matches!(
                                executable.trim_end_matches(".exe"),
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
                            ),
                        "remote executable must be static and must not be a shell"
                    );
                }
            }
            break;
        }
        if remaining == 0 {
            continue;
        }
        if arg.starts_with('-') {
            ensure!(
                arg.contains('=') || matches!(arg, "--help" | "-h" | "--version"),
                "use flag=value or place the flag after the command"
            );
            continue;
        }
        ensure!(!dynamic(arg), "command subcommands must be static");
        if subcommand.is_none() {
            subcommand = Some(arg);
            remaining = match (name, arg) {
                ("gcloud", "alpha" | "compute" | "container") | ("egctl", "config") => 3,
                ("gcloud", "logging" | "projects" | "storage") => 2,
                _ => 1,
            };
        }
        remaining -= 1;
    }
    Ok(())
}

fn dynamic(arg: &str) -> bool {
    arg.starts_with('$') || arg.contains("{{")
}
