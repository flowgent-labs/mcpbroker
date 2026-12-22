use std::time::Duration;

use axum::{
    body::{to_bytes, Body},
    http::{header, HeaderMap, StatusCode},
};

use crate::model::url;

pub fn origin_allowed(headers: &HeaderMap, allowed: &[String]) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if allowed.iter().any(|item| item == origin) {
        return true;
    }
    let Ok(origin) = url(origin) else {
        return false;
    };
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
    else {
        return false;
    };
    let Ok(expected) = url(&format!("{}://{host}", origin.scheme())) else {
        return false;
    };
    let local = origin.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    local
        && origin.origin() == expected.origin()
        && origin.path() == "/"
        && origin.query().is_none()
}

pub async fn read_body(
    body: Body,
    max: usize,
    timeout: Duration,
) -> Result<axum::body::Bytes, StatusCode> {
    let read = to_bytes(body, max);
    let result = if !timeout.is_zero() {
        tokio::time::timeout(timeout, read)
            .await
            .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    } else {
        read.await
    };
    result.map_err(|error| {
        use std::error::Error;
        if error
            .source()
            .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
        {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::BAD_REQUEST
        }
    })
}
