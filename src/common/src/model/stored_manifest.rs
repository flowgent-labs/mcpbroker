use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

// Stored definitions can predate the public manifest contract.
pub(super) fn upgrade(data: &mut Value) {
    let Some(spec) = data.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(Value::Object(backends)) = spec.get("backends") {
        let mut merged = spec
            .get("upstream")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for backend in merged.values_mut() {
            backend["kind"] = json!("api");
        }
        merged.extend(backends.clone());
        spec.remove("upstream");
        spec.insert("backends".into(), json!(named_backends(merged)));
    } else if let Some(Value::Object(mut upstream)) = spec.remove("upstream") {
        for backend in upstream.values_mut() {
            backend["kind"] = json!("api");
        }
        spec.insert("backends".into(), json!(named_backends(upstream)));
    }

    if let Some(backends) = spec.get_mut("backends").and_then(Value::as_array_mut) {
        for backend in backends.iter_mut().filter_map(Value::as_object_mut) {
            upgrade_backend(backend);
        }
    }
    for key in ["auth", "performance"] {
        if let Some(value) = spec.get_mut(key) {
            camel_config(value);
        }
    }

    if let Some(middleware) = spec.get_mut("middleware").and_then(Value::as_object_mut) {
        camel_fields(middleware);
        for table in middleware.values_mut().filter_map(Value::as_object_mut) {
            table.values_mut().for_each(camel_config);
        }
    }

    if spec
        .get("nativeTools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            !tools.is_empty() && tools.iter().all(|tool| tool.get("name").is_some())
        })
        && !spec.contains_key("resolvedNativeTools")
    {
        if let Some(tools) = spec.remove("nativeTools") {
            spec.insert("resolvedNativeTools".into(), tools);
        }
    }
    let acl_names = upgrade_acls(spec);
    let mut operations = BTreeMap::new();
    for key in ["nativeTools", "resolvedNativeTools"] {
        if let Some(tools) = spec.get_mut(key).and_then(Value::as_array_mut) {
            for tool in tools.iter_mut().filter_map(Value::as_object_mut) {
                rename(tool, "backendRef", "backend_ref");
                rename(tool, "backend", "backend_ref");
                rename(tool, "upstream", "backend_ref");
                if key == "resolvedNativeTools" {
                    let backend_ref = tool
                        .entry("backend_ref")
                        .or_insert_with(|| json!("default"));
                    let backend_ref = backend_ref.clone();
                    if let Some(name) = tool.get("name").and_then(Value::as_str) {
                        operations.insert(name.to_owned(), backend_ref);
                    }
                }
                rename(tool, "backend_ref", "backendRef");
                rename(tool, "openapi_path", "openapiPath");
                rename(tool, "input_schema", "inputSchema");
            }
        }
    }
    if let Some(tools) = spec.get_mut("virtualTools").and_then(Value::as_array_mut) {
        tools.retain(|tool| {
            !matches!(
                tool["name"].as_str(),
                Some(
                    "gcp_bq_select_group_platdev"
                        | "gcp_pg_select_group_platdev"
                        | "gcp_gs_cat_etl_platdev"
                        | "gcp_gs_download_etl_platdev"
                        | "gcp_log_query_with_podlabels_for_platdev"
                        | "gcp_log_download_with_podlabels_for_platdev"
                        | "gcp_log_query_with_containername_for_platdev"
                        | "gcp_log_download_with_containername_for_platdev"
                        | "k8s_flink_deployment_describe_for_platdev"
                )
            )
        });
        for tool in tools {
            match tool["name"].as_str() {
                Some("gcp_bq_select_top_platdev") => tool["name"] = json!("gcp_bq_select_top"),
                Some("gcp_pg_select_top_platdev") => tool["name"] = json!("gcp_pg_select_top"),
                _ => (),
            }
            if let Some(pipeline) = tool.get_mut("pipeline").and_then(Value::as_array_mut) {
                for step in pipeline {
                    upgrade_step(step, &operations);
                    upgrade_acl_refs(step, &acl_names);
                    canonical_step(step);
                }
            }
        }
    }
    rename(spec, "sql_acls", "sqlAcls");
}

const LEGACY_ACLS: [(&str, &str, &str); 2] = [
    ("acls", "acl_ref", "database"),
    ("mongo_acls", "mongo_acl", "mongo"),
];

type AclNames = [BTreeMap<String, String>; 2];

fn upgrade_acls(spec: &mut Map<String, Value>) -> AclNames {
    let mut mapping = AclNames::default();
    if !LEGACY_ACLS
        .iter()
        .any(|(list, _, _)| spec.contains_key(*list))
    {
        return mapping;
    }

    let mut acls = spec
        .remove("sql_acls")
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    let mut names: BTreeSet<String> = acls
        .iter()
        .filter_map(|acl| acl["name"].as_str().map(str::to_owned))
        .collect();
    for ((list, _, suffix), renames) in LEGACY_ACLS.into_iter().zip(&mut mapping) {
        let Some(Value::Array(previous)) = spec.remove(list) else {
            continue;
        };
        for mut acl in previous {
            if let Some(name) = acl["name"].as_str() {
                let name = name.to_owned();
                let mut canonical = name.clone();
                let mut index = 0;
                while !names.insert(canonical.clone()) {
                    index += 1;
                    canonical = format!("{name}-{suffix}-{index}");
                }
                acl["name"] = json!(canonical);
                renames.insert(name, canonical);
            }
            acls.push(acl);
        }
    }
    spec.insert("sql_acls".into(), json!(acls));
    mapping
}

fn upgrade_acl_refs(step: &mut Value, names: &AclNames) {
    if let Some(spec) = step.get_mut("spec").and_then(Value::as_object_mut) {
        rename(spec, "sql_acl", "sql_acl_ref");
        for ((_, key, _), renames) in LEGACY_ACLS.into_iter().zip(names) {
            if let Some(reference) = spec.remove(key) {
                let canonical = reference.as_str().and_then(|name| renames.get(name));
                spec.entry("sql_acl_ref")
                    .or_insert_with(|| canonical.map_or(reference, |name| json!(name)));
            }
        }
    }
    if let Some(before) = step
        .get_mut("for_each")
        .and_then(|iteration| iteration.get_mut("before"))
        .and_then(Value::as_array_mut)
    {
        for step in before {
            upgrade_acl_refs(step, names);
        }
    }
}

fn named_backends(backends: Map<String, Value>) -> Vec<Value> {
    backends
        .into_iter()
        .map(|(name, mut backend)| {
            backend["name"] = json!(name);
            if backend["kind"] == "upstream" {
                backend["kind"] = json!("api");
            }
            backend
        })
        .collect()
}

fn upgrade_step(step: &mut Value, operations: &BTreeMap<String, Value>) {
    let Some(kind) = step.get("kind").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    if kind == "foreach" {
        if let Some(new_step) = upgrade_iteration(step, operations) {
            *step = new_step;
        }
        return;
    }
    let Some(spec) = step.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    match kind.as_str() {
        "call"
            if !["backend", "target", "backend_ref", "backendRef"]
                .iter()
                .any(|key| spec.contains_key(*key)) =>
        {
            let name = spec.get("tool").and_then(Value::as_str).unwrap_or_default();
            let backend_ref = operations
                .get(name)
                .cloned()
                .unwrap_or_else(|| json!("default"));
            spec.insert("backend_ref".into(), backend_ref);
            spec.entry("args")
                .and_modify(|args| {
                    if args.is_null() {
                        *args = json!({});
                    }
                })
                .or_insert_with(|| json!({}));
        }
        "command" if !spec.contains_key("invoke") => {
            let mut invoke = Map::new();
            for key in ["shell", "command", "args", "env"] {
                if let Some(value) = spec.remove(key) {
                    invoke.insert(key.into(), value);
                }
            }
            spec.remove("mode");
            spec.insert("invoke".into(), Value::Object(invoke));
        }
        _ => (),
    }
    rename(spec, "backend", "backend_ref");
    rename(spec, "target", "backend_ref");
    if matches!(kind.as_str(), "proxy" | "http") {
        step["kind"] = json!("call");
    }
}

fn upgrade_iteration(step: &Value, operations: &BTreeMap<String, Value>) -> Option<Value> {
    let mut iteration = step["spec"].as_object()?.clone();
    let mut steps = iteration.remove("pipeline")?.as_array()?.clone();
    let terminal = steps.pop()?;
    let mut select = terminal["spec"].as_object()?.clone();
    select.retain(|key, _| matches!(key.as_str(), "from" | "vars" | "expr"));
    let mut action = if let Some(mut action) = steps.pop() {
        upgrade_step(&mut action, operations);
        iteration.insert("result".into(), action["id"].clone());
        for step in &mut steps {
            upgrade_step(step, operations);
        }
        action
    } else {
        json!({"kind":"jq","spec":{"expr":"."}})
    };
    if !steps.is_empty() {
        iteration.insert("before".into(), json!(steps));
    }
    iteration.insert("select".into(), json!(select));
    action["id"] = step["id"].clone();
    action["require"] = step["require"].clone();
    action["for_each"] = json!(iteration);
    Some(action)
}

fn upgrade_backend(backend: &mut Map<String, Value>) {
    let options = match backend.get("kind").and_then(Value::as_str) {
        Some("api") if !backend.contains_key("api") => Some((
            "api",
            &[
                "endpoint",
                "strip_meta",
                "method",
                "path",
                "openapi_path",
                "openapi",
                "enable_mcp_session_forward",
            ][..],
        )),
        Some("database") if backend.contains_key("dialect") => Some((
            "database",
            &[
                "dialect",
                "endpoint",
                "database",
                "schema",
                "host",
                "port",
                "max_connections",
                "connect_timeout",
                "idle_timeout",
            ][..],
        )),
        _ => None,
    };
    if let Some((kind, fields)) = options {
        let mut options = Map::new();
        for name in fields {
            if let Some(value) = backend.remove(*name) {
                options.insert(camel_key(name), value);
            }
        }
        backend.insert(kind.into(), Value::Object(options));
    }
    if backend.get("tunnel").is_some_and(Value::is_string) {
        rename(backend, "tunnel", "tunnelRef");
    } else if let Some(tls) = backend
        .get_mut("tunnel")
        .and_then(Value::as_object_mut)
        .and_then(|tunnel| tunnel.remove("tls"))
    {
        backend.entry("tls").or_insert(tls);
    }
    if let Some(tls) = backend.get_mut("tls").and_then(Value::as_object_mut) {
        if let Some(Value::Bool(enabled)) = tls.remove("enabled") {
            let mode = if !enabled {
                "NONE"
            } else if tls
                .get("client_cert")
                .and_then(Value::as_str)
                .is_some_and(|cert| !cert.is_empty())
            {
                "MTLS"
            } else {
                "TLS"
            };
            tls.entry("mode").or_insert_with(|| json!(mode));
        } else {
            tls.remove("enabled");
        }
        rename(tls, "verify", "certVerify");
        rename(tls, "client_key", "clientKeyEnv");
        rename(tls, "clientKey", "clientKeyEnv");
        rename(tls, "psk_secret_ref", "pskSecretEnv");
        rename(tls, "pskSecretRef", "pskSecretEnv");
        camel_fields(tls);
    }
    if let Some(auth) = backend.get_mut("auth").and_then(Value::as_object_mut) {
        rename(auth, "password_env", "passwordRef");
        rename(auth, "secret_ref", "secretRef");
        if let Some(oidc) = auth.get_mut("oidc").and_then(Value::as_object_mut) {
            rename(oidc, "clientSecretRef", "clientSecretEnv");
            rename(oidc, "client_secret_env", "clientSecretEnv");
            camel_fields(oidc);
        }
        let reference = auth.remove("env");
        let header = auth.remove("header");
        if auth.contains_key("static")
            || reference.as_ref().is_some_and(|value| !value.is_null())
            || header.is_some()
        {
            if let Some(credentials) = auth
                .entry("static")
                .or_insert_with(|| json!({}))
                .as_object_mut()
            {
                rename(credentials, "tokenRef", "tokenEnv");
                rename(credentials, "web_token_env", "tokenEnv");
                rename(credentials, "web_token_file", "tokenFile");
                rename(credentials, "cookie_token_env", "cookieTokenRef");
                camel_fields(credentials);
                credentials.retain(|_, value| !value.is_null());
                if let Some(value) = reference.filter(|value| !value.is_null()) {
                    credentials.insert("tokenEnv".into(), value);
                }
                if let Some(value) = header.filter(|value| !value.is_null()) {
                    credentials.insert("header".into(), value);
                }
            }
        }
    }
    if let Some(permissions) = backend
        .get_mut("permissions")
        .and_then(Value::as_object_mut)
    {
        camel_fields(permissions);
    }
    rename(backend, "file_max_bytes", "fileMaxBytes");
}

fn canonical_step(step: &mut Value) {
    let Some(step) = step.as_object_mut() else {
        return;
    };
    rename(step, "for_each", "forEach");
    if let Some(spec) = step.get_mut("spec").and_then(Value::as_object_mut) {
        rename(spec, "sql_acl", "sqlAclRef");
        camel_fields(spec);
    }
    if let Some(iteration) = step.get_mut("forEach").and_then(Value::as_object_mut) {
        camel_fields(iteration);
        if let Some(before) = iteration.get_mut("before").and_then(Value::as_array_mut) {
            before.iter_mut().for_each(canonical_step);
        }
    }
}

fn camel_config(value: &mut Value) {
    if let Value::Object(fields) = value {
        camel_fields(fields);
        fields.values_mut().for_each(camel_config);
    }
}

fn camel_fields(fields: &mut Map<String, Value>) {
    let renamed: Vec<_> = fields
        .keys()
        .filter(|key| key.contains('_'))
        .map(|key| (key.clone(), camel_key(key)))
        .collect();
    for (old, new) in renamed {
        rename(fields, &old, &new);
    }
}

fn camel_key(key: &str) -> String {
    let mut parts = key.split('_');
    let mut name = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let mut chars = part.chars();
        name.extend(chars.next().into_iter().flat_map(char::to_uppercase));
        name.extend(chars);
    }
    name
}

fn rename(fields: &mut Map<String, Value>, old: &str, new: &str) {
    if let Some(value) = fields.remove(old) {
        fields.entry(new).or_insert(value);
    }
}

#[cfg(test)]
mod tests {
    use crate::model::Manifest;

    #[test]
    fn stored_clickhouse_tools_keep_their_environment_bindings() {
        let path = include_str!(
            "../../../../.agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver/clickhouse-query.v1.virtualmcpserver.yaml"
        );
        let original = Manifest::parse(path).unwrap();
        let persisted = Manifest::from_stored(serde_json::to_value(&original).unwrap()).unwrap();
        for environment in ["platdev", "platsit", "platuat"] {
            for operation in ["columns", "group", "top"] {
                let name = format!("clickhouse_select_{operation}_{environment}");
                let tool = persisted
                    .spec
                    .virtual_tools
                    .iter()
                    .find(|tool| tool.tool.name == name)
                    .unwrap();
                assert_eq!(
                    tool.pipeline[1].spec.backend_ref,
                    format!("clickhouse-mcp_{environment}")
                );
                let properties = &tool.tool.input_schema["properties"];
                assert_eq!(properties["limit"]["default"], 100, "{name}");
                if operation != "columns" {
                    assert_eq!(properties["columns"]["items"]["type"], "string", "{name}");
                }
            }
        }
    }
    use serde_json::json;

    #[cfg(all(feature = "db-postgres", feature = "db-mongodb"))]
    #[test]
    fn stored_same_named_sql_and_mongo_acls_keep_their_policies() {
        let old = json!({
            "apiVersion":"mcpbroker.io/v1", "kind":"VirtualMCPServer",
            "metadata":{"name":"stored-acls"},
            "spec":{
                "backends":[
                    {"name":"pg","kind":"database","dialect":"postgres","endpoint":"postgresql://localhost","database":"fixtures","auth":{"mode":"password","username":"reader","password_env":"FIXTURE_PASSWORD"}},
                    {"name":"mongo","kind":"database","dialect":"mongodb","database":"fixtures","endpoint":"mongodb://localhost"}
                ],
                "sql_acls":[{"name":"readonly","expr":"sql.verb == 'select'"}],
                "mongo_acls":[{"name":"readonly","expr":"mongo.verb == 'find'"}],
                "virtualTools":[{"name":"read","pipeline":[
                    {"id":"rows","kind":"sql","spec":{"backend_ref":"pg","sql_acl":"readonly","allowed_tables":[],"query":"SELECT 1"}},
                    {"id":"docs","kind":"mongo","spec":{"backend_ref":"mongo","mongo_acl":"readonly","allowed_collections":["test"],"query":{"collection":"test","limit":1}}},
                    {"id":"done","kind":"return","spec":{}}
                ]}]
            }
        });
        let manifest = Manifest::from_stored(old).unwrap();
        let sql = &manifest.spec.virtual_tools[0].pipeline[0].spec.sql_acl_ref;
        let mongo = &manifest.spec.virtual_tools[0].pipeline[1].spec.sql_acl_ref;
        assert_ne!(sql, mongo);
        assert!(manifest
            .spec
            .sql_acls
            .iter()
            .any(|acl| &acl.name == sql && acl.expr.starts_with("sql.")));
        assert!(manifest
            .spec
            .sql_acls
            .iter()
            .any(|acl| &acl.name == mongo && acl.expr.starts_with("mongo.")));
    }

    #[test]
    fn stored_pipeline_and_backend_use_the_current_contract_when_reloaded() {
        let old = json!({
            "apiVersion": "mcpbroker.io/v1",
            "kind": "VirtualMCPServer",
            "metadata": {"name": "old-contract"},
            "spec": {
                "backends": {
                    "api": {"kind": "upstream", "endpoint": "https://example.test"},
                    "local-command": {
                        "kind": "command", "tunnel": "local", "permissions": {"allow": ["Bash(echo *)"]}
                    }
                },
                "virtualTools": [{
                    "name": "check",
                    "pipeline": [
                        {"id": "batch", "kind": "foreach", "spec": {
                            "in": "$input.items", "preserveOrder": true,
                            "pipeline": [
                                {"id": "response", "kind": "http", "spec": {
                                    "backend": "api", "method": "GET", "path": "/check"
                                }},
                                {"id": "item", "kind": "emit", "spec": {"from": "$response.body"}}
                            ]
                        }},
                        {"id": "echo", "kind": "command", "spec": {
                            "target": "local-command", "mode": "direct", "command": "echo",
                            "args": ["approved"], "parse": "json"
                        }},
                        {"id": "done", "kind": "return", "spec": {"from": "$batch"}}
                    ]
                }]
            }
        });
        assert!(Manifest::from_resource(old.clone()).is_err());
        let manifest = serde_json::to_value(Manifest::from_stored(old).unwrap()).unwrap();
        let backend = &manifest["spec"]["backends"][0];
        assert_eq!(backend["kind"], "api");
        assert_eq!(backend["name"], "api");

        let steps = &manifest["spec"]["virtualTools"][0]["pipeline"];
        assert_eq!(steps[0]["kind"], "call");
        assert_eq!(steps[0]["spec"]["backendRef"], "api");
        assert_eq!(steps[0]["forEach"]["select"]["from"], "$response.body");
        assert_eq!(steps[1]["spec"]["backendRef"], "local-command");
        assert_eq!(steps[1]["spec"]["invoke"]["args"], json!(["approved"]));
        assert_eq!(steps[1]["spec"]["parse"], "json");
    }
}
