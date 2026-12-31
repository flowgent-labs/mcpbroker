use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use mcpbroker_common::route::vms::workload_path;

use crate::handler::ControlPlane;

pub(super) async fn route(
    State((app, client)): State<(ControlPlane, reqwest::Client)>,
    request: Request,
    next: Next,
) -> Response {
    let domain = &app.config.broker.deploy.domain;
    if !request
        .headers()
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse::<axum::http::uri::Authority>().ok())
        .is_some_and(|authority| authority.host().eq_ignore_ascii_case(domain))
    {
        return next.run(request).await;
    }
    let Some((name, path)) = workload_path(request.uri().path()) else {
        return next.run(request).await;
    };
    let mut endpoint = match app.store.get(name).await {
        Ok(Some(server)) if server.status == "ready" => {
            let Some(endpoint) = server
                .endpoint
                .and_then(|value| mcpbroker_common::model::url(&value).ok())
            else {
                return StatusCode::BAD_GATEWAY.into_response();
            };
            endpoint
        }
        Ok(_) => return next.run(request).await,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    endpoint.set_path(&path);
    endpoint.set_query(request.uri().query());
    let (parts, body) = request.into_parts();
    let response = client
        .request(parts.method, endpoint)
        .headers(forward_headers(&parts.headers))
        .body(reqwest::Body::wrap_stream(body.into_data_stream()))
        .send()
        .await;
    let Ok(response) = response else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let status = response.status();
    let headers = forward_headers(response.headers());
    let mut reply = Body::from_stream(response.bytes_stream()).into_response();
    *reply.status_mut() = status;
    *reply.headers_mut() = headers;
    reply
}

fn forward_headers(headers: &HeaderMap) -> HeaderMap {
    let mut forwarded = headers.clone();
    for name in headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
    {
        forwarded.remove(name.trim());
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "host",
    ] {
        forwarded.remove(name);
    }
    forwarded
}
