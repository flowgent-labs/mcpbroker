use std::path::{Component, Path, PathBuf};

use crate::config::CommandPermissions;
use anyhow::{bail, ensure, Context, Result};

use super::rpc::RpcError;
use regex::Regex;

pub struct Permissions {
    rules: Vec<Rule>,
    envs: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Deny,
    Ask,
    Allow,
}

enum Match {
    Any,
    Command(Regex),
    Read(FileRule),
    Domain,
}

struct Rule {
    tool: Regex,
    decision: Decision,
    matching: Match,
}

struct FileRule {
    pattern: Regex,
    anchor: Anchor,
    negated: bool,
}

enum Anchor {
    Workspace,
    Home,
    Filesystem,
}

impl Permissions {
    pub fn new(config: CommandPermissions) -> Result<Self> {
        let envs = config
            .prefix_envs
            .unwrap_or_else(|| vec!["KUBE_".into(), "KUBECONFIG".into()]);
        for entry in &envs {
            ensure!(
                valid_env(entry.trim_end_matches('*')),
                "invalid permission environment name"
            );
        }
        let mut rules = Vec::new();
        let deny = config.deny.unwrap_or_else(|| {
            [
                "Read(.credentials)",
                "Read(./.env)",
                "Read(./.env.*)",
                "Read(./secrets/**)",
                "Read(.claude/settings.json)",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect()
        });
        for (decision, entries) in [
            (Decision::Deny, deny),
            (Decision::Ask, config.ask),
            (Decision::Allow, config.allow),
        ] {
            for entry in entries {
                rules.push(
                    compile(entry.trim(), decision)
                        .with_context(|| format!("command permission {entry:?}"))?,
                );
            }
        }
        Ok(Self { rules, envs })
    }

    pub fn allows_env(&self, name: &str) -> bool {
        valid_env(name)
            && !name.to_ascii_uppercase().starts_with("MCP_RELAY_")
            && self.envs.iter().any(|rule| {
                let (rule, name) = if cfg!(windows) {
                    (rule.to_ascii_uppercase(), name.to_ascii_uppercase())
                } else {
                    (rule.to_owned(), name.to_owned())
                };
                if rule.ends_with(['_', '*']) {
                    name.starts_with(rule.trim_end_matches('*'))
                } else {
                    name == rule
                }
            })
    }

    pub fn authorize(
        &self,
        tool: &str,
        names: &[&str],
        basename: &str,
        args: &[String],
        project: &Path,
    ) -> Result<(), RpcError> {
        let argv: Vec<String> = names
            .iter()
            .chain(std::iter::once(&basename))
            .map(|name| {
                std::iter::once(*name)
                    .chain(args.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join("\0")
            })
            .collect();
        for rule in &self.rules {
            if !rule.tool.is_match(tool) {
                continue;
            }
            let matches = match &rule.matching {
                Match::Any => true,
                Match::Command(pattern) => {
                    let variants = if rule.decision == Decision::Allow {
                        &argv[..names.len()]
                    } else {
                        &argv
                    };
                    variants.iter().any(|value| pattern.is_match(value))
                }
                _ => false,
            };
            if matches {
                return match rule.decision {
                    Decision::Deny => Err(denied("command denied by permissions")),
                    Decision::Ask => Err(denied("command requires approval")),
                    Decision::Allow => self.check_read_operands(basename, args, project),
                };
            }
        }
        Err(denied("command is not allowlisted"))
    }

    fn check_read_operands(
        &self,
        name: &str,
        args: &[String],
        project: &Path,
    ) -> Result<(), RpcError> {
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "cat" | "head" | "tail" | "ls" | "get-content" | "get-childitem"
        ) {
            return Ok(());
        }
        let mut flags = true;
        for arg in args {
            if flags && arg == "--" {
                flags = false;
                continue;
            }
            if arg == "-" || (flags && arg.starts_with('-')) {
                continue;
            }
            let path = project.join(arg);
            let resolved =
                resolve_path(&path).map_err(|_| denied("file operand could not be resolved"))?;
            if self.rules.iter().any(|rule| {
                rule.decision != Decision::Allow
                    && rule.tool.is_match("Read")
                    && match &rule.matching {
                        Match::Any => true,
                        Match::Read(file) => file.refuses(project, &normalize(&path), &resolved),
                        _ => false,
                    }
            }) {
                return Err(denied("file operand refused by permissions"));
            }
        }
        Ok(())
    }
}

fn compile(entry: &str, decision: Decision) -> Result<Rule> {
    let (tool, spec) = match entry.split_once('(') {
        Some((tool, spec)) => (
            tool,
            Some(
                spec.strip_suffix(')')
                    .context("expected Tool(specifier)")?
                    .trim(),
            ),
        ),
        None => (entry, None),
    };
    ensure!(
        !tool.is_empty()
            && tool
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_*-".contains(&b)),
        "invalid permission tool name"
    );
    ensure!(
        decision != Decision::Allow
            || !tool.contains('*')
            || tool.starts_with("mcp__") && tool.ends_with("__*"),
        "only named MCP servers can use an allow wildcard in the tool name"
    );
    let matching = match (tool, spec) {
        (_, None | Some("*")) => Match::Any,
        ("Bash" | "PowerShell" | "WinDOS" | "Monitor", Some(spec)) => Match::Command(
            command_pattern(spec, matches!(tool, "PowerShell" | "WinDOS"))?,
        ),
        ("Read" | "Edit" | "Cd", Some(spec)) => {
            Match::Read(FileRule::new(spec, decision, tool == "Cd")?)
        }
        ("WebFetch", Some(spec)) => {
            let domain = spec
                .strip_prefix("domain:")
                .context("expected WebFetch(domain:...)")?;
            ensure!(
                !domain.is_empty()
                    && !domain.contains("..")
                    && domain
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".*-".contains(&b)),
                "invalid domain"
            );
            Match::Domain
        }
        _ => bail!("unsupported permission tool specifier"),
    };
    let tool = Regex::new(&format!("^{}$", wildcard(tool, ".*")))?;
    Ok(Rule {
        tool,
        decision,
        matching,
    })
}

fn command_pattern(spec: &str, fold: bool) -> Result<Regex> {
    let spec = spec
        .strip_suffix(":*")
        .map_or_else(|| spec.to_owned(), |prefix| format!("{prefix} *"));
    ensure!(
        !spec.chars().any(char::is_control),
        "invalid command pattern"
    );
    let mut quote = None;
    let mut word = String::new();
    let mut started = false;
    let mut words = Vec::new();
    for ch in spec.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => word.push(ch),
            None if matches!(ch, '\'' | '"') => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                started = true;
                word.push(ch);
            }
        }
    }
    if started {
        words.push(word);
    }
    ensure!(
        quote.is_none() && words.first().is_some_and(|word| !word.is_empty()),
        "invalid command pattern"
    );
    let mut pattern = String::from(if fold { "(?i)^" } else { "^" });
    for (index, word) in words.iter().enumerate() {
        let last = index + 1 == words.len();
        if index != 0 && last && word == "*" && spec.matches('*').count() == 1 {
            pattern.push_str("(?:\0.*)?");
            continue;
        }
        if index != 0 {
            pattern.push('\0');
        }
        pattern.push_str(&wildcard(word, if word == "*" { ".*" } else { "[^\0]*" }));
        if last && word != "*" && word.ends_with('*') {
            pattern.push_str("(?:\0.*)?");
        }
    }
    pattern.push('$');
    Ok(Regex::new(&pattern)?)
}

fn wildcard(value: &str, star: &str) -> String {
    value
        .split('*')
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join(star)
}

impl FileRule {
    fn new(spec: &str, decision: Decision, exact: bool) -> Result<Self> {
        let negated = spec.starts_with('!');
        let spec = spec.strip_prefix('!').unwrap_or(spec);
        ensure!(
            !negated || decision != Decision::Allow && !spec.starts_with(['/', '~']),
            "invalid negated path"
        );
        let (anchor, relative) = if let Some(p) = spec.strip_prefix("//") {
            (Anchor::Filesystem, p)
        } else if let Some(p) = spec.strip_prefix("~/") {
            (Anchor::Home, p)
        } else {
            (
                Anchor::Workspace,
                spec.strip_prefix("./")
                    .unwrap_or_else(|| spec.trim_start_matches('/')),
            )
        };
        let relative = relative.trim_end_matches('/');
        let mut pattern = String::from("^");
        if spec == relative
            && !exact
            && (!relative.contains('/')
                || (decision != Decision::Allow
                    && relative.ends_with("/**")
                    && relative.matches('/').count() == 1))
        {
            pattern.push_str("(?:[^/]+/)*");
        }
        let mut segments = relative.split('/').peekable();
        let mut needs_separator = false;
        while let Some(segment) = segments.next() {
            ensure!(
                !matches!(segment, "" | "." | ".."),
                "invalid permission path component"
            );
            if segment == "**" && segments.peek().is_none() {
                if needs_separator {
                    pattern.push_str("(?:/.*)?");
                } else {
                    pattern.push_str(".*");
                }
                break;
            }
            if needs_separator {
                pattern.push('/');
            }
            if segment == "**" {
                pattern.push_str("(?:[^/]+/)*");
                needs_separator = false;
                continue;
            }
            for ch in segment.chars() {
                match ch {
                    '*' => pattern.push_str("[^/]*"),
                    '?' => pattern.push_str("[^/]"),
                    ch => pattern.push_str(&regex::escape(&ch.to_string())),
                }
            }
            needs_separator = true;
        }
        pattern.push_str(if exact { "$" } else { "(?:/.*)?$" });
        Ok(Self {
            pattern: Regex::new(&pattern)?,
            anchor,
            negated,
        })
    }

    fn refuses(&self, project: &Path, original: &Path, resolved: &Path) -> bool {
        let matches = |path: &Path| {
            let relative = match &self.anchor {
                Anchor::Workspace => path.strip_prefix(project).ok(),
                Anchor::Home => {
                    return std::env::home_dir()
                        .and_then(|home| path.strip_prefix(home).ok())
                        .is_some_and(|part| {
                            self.pattern
                                .is_match(&part.to_string_lossy().replace('\\', "/"))
                        })
                }
                Anchor::Filesystem => Some(path),
            };
            relative.is_some_and(|part| {
                let value = part.to_string_lossy().replace('\\', "/");
                self.pattern.is_match(value.trim_start_matches('/'))
            })
        };
        if self.negated {
            !(matches(original) && matches(resolved))
        } else {
            matches(original) || matches(resolved)
        }
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            _ => clean.push(component),
        }
    }
    clean
}

fn resolve_path(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
            let name = path.file_name().context("invalid file operand")?;
            Ok(resolve_path(path.parent().context("no file parent")?)?.join(name))
        }
        Err(error) => Err(error.into()),
    }
}

fn valid_env(name: &str) -> bool {
    name.as_bytes().split_first().is_some_and(|(&first, rest)| {
        (first.is_ascii_alphabetic() || first == b'_')
            && rest
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    })
}

pub fn denied(message: &str) -> RpcError {
    RpcError::new(-32000, message).data(
        serde_json::json!({"reason":"permission_denied","exit_code":-1,"stdout":"","stderr":""}),
    )
}
