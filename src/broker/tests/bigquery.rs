#![cfg(feature = "db-bigquery")]

use std::sync::{Arc, Mutex};

use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json, Router,
};
use mcpbroker_common::{config::Config, model::Manifest};
use serde_json::{json, Value};
use tokio::net::TcpListener;

const SOURCE: &str = r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: bigquery-fixture}
spec:
  backends:
    auths:
      - name: warehouse
        mode: anonymous
    services:
      - name: warehouse
        kind: database
        database:
          dialect: bigquery
          endpoint: http://127.0.0.1:1
          database: fixture-project
        authRef: warehouse
  sqlAcls:
    - name: readonly
      expr: sql.verb == 'select' && sql.projections == ['id']
  virtualTools:
    - name: query
      inputSchema:
        type: object
        required: [query]
        properties:
          query: {type: string}
      pipeline:
        - id: results
          kind: sql
          spec:
            backendRef: warehouse
            sqlAclRef: readonly
            allowedTables: [fixture-project.analytics.events]
            query: '$input.query'
            timeout: 5s
        - id: done
          kind: return
          spec: {from: '$results'}
"#;

type Requests = Arc<Mutex<Vec<String>>>;

#[tokio::test]
async fn bigquery_sdk_reads_job_pages_and_maps_authentication_errors() {
    tokio::task::LocalSet::new().run_until(run()).await;
}

async fn run() {
    let fixture = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = fixture.local_addr().unwrap();
    let requests = Requests::default();
    let app = Router::new().fallback(respond).with_state(requests.clone());
    let server = tokio::spawn(async move { axum::serve(fixture, app).await.unwrap() });

    let file = tempfile::NamedTempFile::new().unwrap();
    let definition = SOURCE.replace("127.0.0.1:1", &endpoint.to_string());
    Manifest::parse(&definition).unwrap();
    std::fs::write(file.path(), &definition).unwrap();
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = Config::default();
    config.server.broker.bind = free.local_addr().unwrap();
    let url = format!("http://{}", config.server.broker.bind);
    drop(free);
    let broker = tokio::task::spawn_local(mcpbroker_runtime::run(
        config,
        mcpbroker_runtime::BrokerSource::Manifest(file.path().to_owned()),
    ));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !client
            .get(format!("{url}/healthz"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let call = |query: &'static str| {
        let request = client.post(format!("{url}/mcp")).json(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "query", "arguments": {"query": query}}
        }));
        async move { request.send().await.unwrap().json::<Value>().await.unwrap() }
    };

    let denied = call("SELECT id FROM `fixture-project.analytics.private_events`").await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    assert!(requests.lock().unwrap().is_empty());

    let reply = call("SELECT id FROM `fixture-project.analytics.events`").await;
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .expect("result body");
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({"rows":[{"id":1},{"id":2}],"rowCount":2})
    );

    let reply = call("SELECT id FROM `fixture-project.analytics.events` WHERE id = 50").await;
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"], "database_authentication_failed",
        "{reply}"
    );
    assert!(!reply.to_string().contains("fixture-secret"), "{reply}");
    let seen = requests.lock().unwrap();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(
        seen[0].starts_with("POST") && seen[1].starts_with("GET"),
        "{seen:?}"
    );
    broker.abort();
    server.abort();
}

async fn respond(State(requests): State<Requests>, request: Request) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    requests.lock().unwrap().push(format!("{method} {uri}"));
    let page = method == "GET";
    let expected_path = "/bigquery/v2/projects/fixture-project/queries";
    if page {
        assert_eq!(uri.path(), format!("{expected_path}/job-fixture"));
    } else {
        assert_eq!(uri.path(), expected_path);
    }
    if !page {
        let bytes = axum::body::to_bytes(request.into_body(), 16_384)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let query = body["query"].as_str().unwrap();
        assert!(
            query.contains("TO_JSON_STRING") && query.contains("fixture-project.analytics.events"),
            "{body}"
        );
        if query.contains("WHERE id = 50") {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error":{"code":401,"message":"fixture-secret","status":"UNAUTHENTICATED"}
                })),
            )
                .into_response();
        }
    } else {
        assert!(uri
            .query()
            .unwrap_or_default()
            .contains("pageToken=next-page"));
    }
    let mut response = json!({
        "kind": if page { "bigquery#getQueryResultsResponse" } else { "bigquery#queryResponse" },
        "jobComplete": true, "totalRows": "2",
        "jobReference": {"projectId":"fixture-project", "jobId":"job-fixture", "location":"US"},
        "schema": {"fields":[{"name":"row_json", "type":"STRING", "mode":"NULLABLE"}]},
        "rows":[{"f":[{"v": if page { "{\"id\":2}" } else { "{\"id\":1}" }}]}]
    });
    if !page {
        response["pageToken"] = json!("next-page");
    }
    Json(response).into_response()
}
