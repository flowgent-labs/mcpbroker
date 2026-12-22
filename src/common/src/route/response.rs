use anyhow::Result;

pub async fn collect_http(response: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    use anyhow::ensure;
    use futures::StreamExt;

    let mut stream = response.bytes_stream();
    let mut data = Vec::new();
    while let Some(bytes) = stream.next().await {
        let bytes = bytes?;
        ensure!(
            bytes.len() <= max.saturating_sub(data.len()),
            "upstream response exceeds the configured size limit"
        );
        data.extend_from_slice(&bytes);
    }
    Ok(data)
}

pub async fn limit_http(
    response: axum::response::Response,
    max: usize,
) -> axum::response::Response {
    use axum::{
        body::{self, Body},
        http::StatusCode,
        response::IntoResponse,
    };

    let (parts, stream) = response.into_parts();
    match body::to_bytes(stream, max).await {
        Ok(bytes) => axum::response::Response::from_parts(parts, Body::from(bytes)),
        Err(error) => {
            tracing::warn!(%error, "HTTP response exceeded its configured bound or could not be read");
            (StatusCode::BAD_GATEWAY, "response unavailable").into_response()
        }
    }
}
