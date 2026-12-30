use std::time::Duration;

use axum::{
    extract::Multipart,
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use mcpbroker_common::config::{ArtifactConfig, Config};
use serde_json::{json, Value};
use tokio::net::TcpListener;

const PAYLOAD: &[u8] = &[0, 1, 127, 128, 255, 10];

#[tokio::test]
async fn native_file_transfer_preserves_bytes_and_session_correlation() {
    tokio::task::LocalSet::new().run_until(verify()).await;
}

async fn verify() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/binary",
            get(|| async { ([("content-type", "application/octet-stream")], PAYLOAD) }),
        )
        .route(
            "/upload",
            post(|headers: HeaderMap, mut multipart: Multipart| async move {
                let file = multipart.next_field().await.unwrap().unwrap();
                assert_eq!(file.name(), Some("file"));
                assert_eq!(file.bytes().await.unwrap().as_ref(), PAYLOAD);
                Json(json!({"session": headers["x-mcp-session-id"].to_str().unwrap()}))
            }),
        )
        .route(
            "/no-session",
            get(|headers: HeaderMap| async move {
                Json(json!({"forwarded": headers.contains_key("x-mcp-session-id")}))
            }),
        );
    let remote = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let work = tempfile::tempdir().unwrap();
    let path = work.path().join("manifest.json");
    let endpoint = format!("http://{upstream}");
    let files = json!({
        "openapi":"3.0.3", "paths":{
            "/binary":{"get":{"operationId":"Download"}},
            "/upload":{"post":{"operationId":"Upload", "requestBody":{"required":true,
                "content":{"multipart/form-data":{"schema":{"type":"string","format":"binary"}}}}}}
        }
    });
    let private =
        json!({"openapi":"3.0.3","paths":{"/no-session":{"get":{"operationId":"NoSession"}}}});
    let manifest = json!({
        "apiVersion":"mcpbroker.io/v1", "kind":"VirtualMCPServer", "metadata":{"name":"native-files"},
        "spec":{
            "backends":{"static_services":[
                {"name":"files","kind":"api","api":{"endpoint":endpoint,"openapi":files}},
                {"name":"private","kind":"api","api":{"endpoint":endpoint,"openapi":private,"enableMcpSessionForward":false}}
            ]},
            "nativeTools":[{"backendRef":"files"},{"backendRef":"private"}]
        }
    });
    std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let listen = socket.local_addr().unwrap();
    drop(socket);
    let mut config = Config::default();
    config.server.broker.bind = listen;
    config.storage.sqlite.url = format!("sqlite://{}", work.path().join("catalog.db").display());
    config.secrets = mcpbroker_common::config::Secrets::from_environment(
        [(
            "TFS_KEY".into(),
            "fixture-native-file-transfer-test-key".into(),
        )]
        .into(),
    );
    config.broker.tfs = Some(ArtifactConfig {
        directory: work.path().join("tfs"),
        secret_ref: "TFS_KEY".into(),
        ttl: Duration::from_secs(30),
        max_bytes: 32,
    });
    let broker = tokio::task::spawn_local(mcpbroker_runtime::run(
        config,
        mcpbroker_runtime::BrokerSource::Manifest(path),
    ));
    let client = reqwest::Client::new();
    let base = format!("http://{listen}");
    tokio::time::timeout(Duration::from_secs(5), async {
        while client.get(format!("{base}/healthz")).send().await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let rpc = |method: &str, params: Value| {
        client
            .post(format!("{base}/mcp"))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
    };
    let initialize = rpc("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}))
        .send().await.unwrap().error_for_status().unwrap();
    let session = initialize.headers()["mcp-session-id"].clone();
    assert_eq!(
        uuid::Uuid::parse_str(session.to_str().unwrap())
            .unwrap()
            .get_version_num(),
        7
    );
    let listed: Value = rpc("tools/list", json!({}))
        .header("mcp-session-id", session.clone())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut tools: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    tools.sort_unstable();
    assert_eq!(tools, ["download", "no_session", "upload"]);

    let upload = client
        .post(format!("{base}/_/tfs/upload/fixture.bin"))
        .body(PAYLOAD)
        .send()
        .await
        .unwrap();
    assert_eq!(upload.status(), 201);
    let upload: Value = upload.json().await.unwrap();
    let call = |name: &str, arguments: Value| {
        rpc("tools/call", json!({"name":name,"arguments":arguments}))
            .header("mcp-session-id", session.clone())
    };
    let reply = call(
        "upload",
        json!({"file":format!("@{}", upload["path"].as_str().unwrap())}),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(content(reply).await["session"], session.to_str().unwrap());
    assert_eq!(
        client
            .get(upload["download_url"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        content(call("no_session", json!({})).send().await.unwrap()).await["forwarded"],
        false
    );

    let download = content(call("download", json!({})).send().await.unwrap()).await;
    assert_eq!(download["kind"], "dl.tfs.mcpfather.com/v1");
    let url = download["url"].as_str().unwrap();
    assert!(
        url.starts_with(&format!("{base}/_/tfs/download/download/")),
        "{url}"
    );
    for _ in 0..2 {
        let response = client
            .get(url)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(response.bytes().await.unwrap().as_ref(), PAYLOAD);
    }
    assert_eq!(
        client
            .get(url.split_once('?').unwrap().0)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .post(format!("{base}/_/tfs/upload/oversized.bin"))
            .body(vec![0; 33])
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    broker.abort();
    remote.abort();
}

async fn content(reply: reqwest::Response) -> Value {
    let result: Value = reply.json().await.unwrap();
    assert!(
        result.get("error").is_none() && result["result"]["isError"] != true,
        "{result}"
    );
    serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}
