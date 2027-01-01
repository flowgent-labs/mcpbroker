use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{header, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    Json, Router,
};
use mcpbroker_common::{
    config::Config,
    model::{BackendAuth, BackendTunnel, Manifest, UpstreamAuth},
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

const NAME: &str = "clickhouse_select_top_platdev";
const SESSION: &str = "clickhouse-session";
const PROTOCOL: &str = "2025-03-26";
const SELECT: &str =
    "SELECT `job_name`, `status`, `started_at` FROM `etl_dev`.`job_runs` ORDER BY `version_id` DESC LIMIT ";
const CUSTOM_SELECT: &str =
    "SELECT `status`, `job_name` FROM `etl_dev`.`job_runs` WHERE toString(`status`) = base64Decode('ZmFpbGVk') ORDER BY `version_id` ASC LIMIT 16";

#[derive(Default)]
struct Counters {
    requests: AtomicUsize,
    closed: AtomicUsize,
}

#[tokio::test]
async fn clickhouse_proxy_has_independent_sessions_and_validates_the_local_contract() {
    tokio::task::LocalSet::new()
        .run_until(verify_clickhouse_proxy())
        .await;
}

async fn verify_clickhouse_proxy() {
    let counters = Arc::new(Counters::default());
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = upstream.local_addr().unwrap();
    let app = Router::new()
        .route("/mcp", any(clickhouse))
        .with_state(counters.clone());
    let remote = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let files = tempfile::tempdir().unwrap();
    let mut manifest = Manifest::parse(include_str!(
        "../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml"
    ))
    .unwrap();
    let backend = manifest
        .spec
        .backends
        .iter_mut()
        .find(|backend| backend.name == "clickhouse-mcp_platdev")
        .unwrap();
    backend.endpoint = format!("http://{address}/mcp");
    backend.tunnel = Some(BackendTunnel::Reference("local".into()));
    let mut auth = UpstreamAuth::default();
    auth.env = Some("FIXTURE_UPSTREAM_TOKEN".into());
    backend.auth = Some(BackendAuth::Http(auth));
    let tool = manifest
        .spec
        .virtual_tools
        .iter_mut()
        .find(|tool| tool.tool.name == NAME)
        .unwrap();
    tool.tool.input_schema["additionalProperties"] = json!(true);
    let file = files.path().join("manifest.json");
    std::fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();

    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let listen = socket.local_addr().unwrap();
    drop(socket);
    let mut config = Config::default();
    config.server.broker.bind = listen;
    config.broker.secret_dir = files.path().to_path_buf();
    let reference = manifest
        .spec
        .secret_ref
        .as_deref()
        .expect("ClickHouse example must select a VMS secret");
    std::fs::write(
        config.broker.secret_path(reference).unwrap(),
        "FIXTURE_UPSTREAM_TOKEN=fixture-gateway-token\nRELAY_PSK=fixture-only-key\n",
    )
    .unwrap();
    let mut broker = tokio::task::spawn_local(mcpbroker_runtime::run(
        config,
        mcpbroker_runtime::BrokerSource::Manifest(file),
    ));
    let client = reqwest::Client::new();
    let health = format!("http://{listen}/healthz");
    let readiness = tokio::time::timeout(Duration::from_secs(5), async {
        while !client
            .get(&health)
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    tokio::select! {
        result = &mut broker => panic!("proxy broker exited before becoming ready: {result:?}"),
        result = readiness => result.expect("proxy broker did not become ready"),
    }
    let endpoint = format!("http://{listen}/mcp");
    let request = |method: &'static str, params: Value| {
        client
            .post(&endpoint)
            .bearer_auth("caller-token")
            .json(&json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}))
    };
    let listed: Value = request("tools/list", Value::Null)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 9, "{listed}");
    let top = tools.iter().find(|tool| tool["name"] == NAME).unwrap();
    assert_eq!(top["inputSchema"]["additionalProperties"], false);
    assert!(top["inputSchema"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("limit")));
    for extra in [
        json!({"query":"SELECT 1"}),
        json!({"limit":501}),
        json!({"limit":0}),
        json!({"limit":"10"}),
        json!({"columns": ["unknown_column"]}),
        json!({"columns": ["status", "status"]}),
        json!({"order_columns": ["status"]}),
        json!({"filter": {"status; DROP TABLE job_runs": "failed"}}),
        json!({"filter": {"version_id": {"> 1": 1}}}),
        json!({"database": "forbidden"}),
        json!({"table_name": "job_runs; SELECT 1"}),
    ] {
        let mut args = target();
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let reply: Value = request("tools/call", json!({"name":NAME,"arguments":args}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    let hidden: Value = request("tools/call", json!({"name":"run_query"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hidden["error"]["code"], -32602, "{hidden}");
    assert_eq!(counters.requests.load(Ordering::Relaxed), 0);

    for (limit, expected, tool_error) in [
        (0, "9223372036854775809", false),
        (500, "empty rows", false),
        (11, "JSON-RPC error -32602", true),
        (12, "reported a tool error", true),
        (13, "response id", true),
        (14, "upstream response exceeds", true),
        (15, "HTTP 307", true),
        (16, "custom rows", false),
    ] {
        let mut args = target();
        if limit != 0 {
            args["limit"] = json!(limit);
        }
        if limit == 16 {
            args["columns"] = json!(["status", "job_name"]);
            args["filter"] = json!({"status": "failed"});
            args["order_columns"] = json!(["version_id"]);
            args["order_direction"] = json!("asc");
        }
        let reply: Value = request("tools/call", json!({"name":NAME,"arguments":args}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["result"]["isError"] == true, tool_error, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains(expected) && !text.contains("private") && !text.contains("unprojected"),
            "{text}"
        );
    }
    assert_eq!(counters.closed.load(Ordering::Relaxed), 8);
    broker.abort();
    remote.abort();
}

fn target() -> Value {
    json!({"database":"etl_dev","table_name":"job_runs"})
}

async fn clickhouse(State(counters): State<Arc<Counters>>, request: Request) -> Response {
    counters.requests.fetch_add(1, Ordering::Relaxed);
    assert_eq!(
        request.headers()[header::AUTHORIZATION],
        "Bearer fixture-gateway-token"
    );
    if request.method() == Method::DELETE {
        assert_eq!(request.headers()["mcp-session-id"], SESSION);
        counters.closed.fetch_add(1, Ordering::Relaxed);
        return StatusCode::NO_CONTENT.into_response();
    }
    assert_eq!(request.method(), Method::POST);
    let headers = request.headers().clone();
    let data = to_bytes(request.into_body(), 8192).await.unwrap();
    let request: Value = serde_json::from_slice(&data).unwrap();
    let id = &request["id"];
    assert_eq!(request["jsonrpc"], "2.0");
    if request["method"] == "initialize" {
        assert!(!headers.contains_key("mcp-session-id"));
        return ([("mcp-session-id", SESSION)], Json(json!({
            "jsonrpc":"2.0", "id":id, "result":{"protocolVersion":PROTOCOL,"capabilities":{"tools":{}}}
        }))).into_response();
    }
    assert_eq!(headers["mcp-session-id"], SESSION);
    assert_eq!(headers["mcp-protocol-version"], PROTOCOL);
    if request["method"] == "notifications/initialized" {
        return StatusCode::ACCEPTED.into_response();
    }
    assert_eq!(request["method"], "tools/call");
    assert_ne!(id, &json!(2));
    assert_eq!(request["params"]["name"], "run_query");
    let args = request["params"]["arguments"].as_object().unwrap();
    assert_eq!(args.len(), 1);
    let query = args["query"].as_str().unwrap();
    if query == CUSTOM_SELECT {
        return Json(json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"custom rows"}]}})).into_response();
    }
    let limit = query.strip_prefix(SELECT).expect(query);
    let result = match limit {
        "100" => serde_json::from_str(r#"{"content":[{"type":"text","text":"unprojected"}],"structuredContent":{"rows":[{"started_at_ns":9223372036854775809}]}}"#).unwrap(),
        "11" => return Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"private detail"}})).into_response(),
        "12" => json!({"isError":true,"content":[{"type":"text","text":"private details"}]}),
        "13" => return Json(json!({"jsonrpc":"2.0","id":"mismatched","result":{"content":[]}})).into_response(),
        "14" => json!({"content":[{"type":"text","text":"x".repeat(1024 * 1024)}]}),
        "15" => return (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, "/other")]).into_response(),
        "500" => {
            let data = json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"empty rows"}]}});
            return ([(header::CONTENT_TYPE,"text/event-stream")], format!("event: message\ndata: {data}\n\n")).into_response();
        }
        _ => panic!("unexpected SQL limit {limit}"),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
