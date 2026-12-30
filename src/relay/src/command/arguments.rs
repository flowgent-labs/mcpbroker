use mcpbroker_common::model::rpc::RpcError;
use regex::Regex;

use super::{
    policy::{denied, invalid},
    shell::is_shell,
};

pub(super) fn validate(argv: &[String]) -> Result<(), RpcError> {
    let mut total = 0;
    for arg in argv {
        total += arg.len();
        if arg.len() > 4096 || total > 16 * 1024 || arg.bytes().any(|b| b < 0x20) {
            return Err(invalid(
                "command arguments exceed their size limit or contain control characters",
            ));
        }
    }
    Ok(())
}

pub(super) fn authorize(
    name: &str,
    argv: &[String],
    configured: Option<&Vec<String>>,
) -> Result<(), RpcError> {
    let label = r"^([a-z0-9]([-a-z0-9]{0,61}[a-z0-9])?)?$";
    let flags: Option<&[&str]> = match name {
        "egctl" => Some(&["--namespace", "-n"]),
        "find" => Some(&[
            "-name",
            "-iname",
            "-path",
            "-type",
            "-maxdepth",
            "-mindepth",
            "-print",
            "-print0",
        ]),
        "gcloud" => Some(&[
            "--project",
            "--account",
            "--format",
            "--limit",
            "--quiet",
            "--freshness",
            "--order",
            "--range",
            "--verbosity",
            "--location",
            "--no-use-legacy-sql",
        ]),
        "grep" => Some(&["-e", "-F", "-E", "-i", "-n", "-v", "-w", "-c", "-m"]),
        "kubectl" => Some(&[
            "--namespace",
            "-n",
            "--request-timeout",
            "-o",
            "--output",
            "--field-selector",
            "-l",
            "--selector",
            "--filename",
            "-f",
            "--dry-run",
            "--ignore-not-found",
            "--wait",
            "--sort-by",
            "--since",
            "--since-time",
            "--tail",
            "--limit-bytes",
            "--timestamps",
            "--previous",
            "-p",
            "--container",
            "-c",
            "--pod-running-timeout",
            "--image",
            "--attach",
            "--profile",
            "--quiet",
        ]),
        "ls" => Some(&["-a", "-l", "-la", "-al", "-h", "-lh"]),
        _ => None,
    };
    let mut after_delimiter = false;
    for (index, arg) in argv.iter().enumerate() {
        if name == "find"
            && matches!(
                arg.as_str(),
                "-delete"
                    | "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-fls"
                    | "-fprint"
                    | "-fprint0"
                    | "-fprintf"
            )
        {
            return Err(denied("action is outside the read-only allowlist"));
        }
        if arg == "-" || !arg.starts_with('-') || (flags.is_none() && configured.is_none()) {
            continue;
        }
        if after_delimiter {
            return Err(invalid("value must not start with '-' after '--'"));
        }
        if arg == "--" {
            after_delimiter = true;
            if name == "kubectl" && argv.get(index + 1).is_some_and(|next| is_shell(next)) {
                return Err(denied("remote shell executables are not supported"));
            }
            continue;
        }
        let (flag, attached) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(flag, value)| (flag, Some(value)));
        let allowed = match configured {
            Some(explicit) => explicit.iter().any(|value| value == flag),
            None => flags.is_some_and(|values| values.contains(&flag)),
        };
        if !allowed || attached.is_some_and(|value| value.starts_with('-')) {
            return Err(invalid("flag or its value is not allowlisted"));
        }
        let pattern = match (name, flag) {
            ("egctl" | "kubectl", "--namespace" | "-n") | ("kubectl", "--container" | "-c") => {
                Some(label)
            }
            ("gcloud", "--project") => {
                Some(r"^(?:[A-Za-z0-9][A-Za-z0-9.-]*:)?(?:[a-z][-a-z0-9]{4,28}[a-z0-9]|[0-9]+)$")
            }
            ("gcloud", "--account") => Some(r"^[A-Za-z0-9][A-Za-z0-9_.@+:/%=-]*$"),
            _ => None,
        };
        if let Some(pattern) = pattern {
            let value = attached.or_else(|| argv.get(index + 1).map(String::as_str));
            if !value.is_some_and(|value| {
                Regex::new(pattern)
                    .expect("static argument pattern")
                    .is_match(value)
            }) {
                return Err(invalid(format!("invalid identifier value for {flag}")));
            }
        }
    }
    Ok(())
}
