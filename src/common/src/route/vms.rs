use crate::model::validate_name;

pub const INVENTORY_PATH: &str = "/_/mcpbroker/native-tools";
pub const INVENTORY_TOKEN_HEADER: &str = "x-mcpbroker-inventory-token";
pub const INVENTORY_TOKEN_ENV: &str = "MCP_BROKER_INVENTORY_TOKEN";

const METADATA: &str = "/.well-known/oauth-protected-resource/";

/// Translate the public path into a workload name and its internal MCP path.
pub fn workload_path(path: &str) -> Option<(&str, String)> {
    if let Some(name) = path.strip_prefix(METADATA) {
        validate_name(name).ok()?;
        return Some((name, "/.well-known/oauth-protected-resource/mcp".into()));
    }
    let path = path.strip_prefix('/')?;
    let (name, suffix) = path.split_once('/').unwrap_or((path, ""));
    validate_name(name).ok()?;
    if suffix.is_empty() {
        Some((name, "/mcp".into()))
    } else if suffix.starts_with("_/tfs/") {
        Some((name, format!("/mcp/{suffix}")))
    } else {
        None
    }
}
