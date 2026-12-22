use std::time::Duration;

use anyhow::Result;
use mcp_broker_common::model::RetryPolicy;

use super::Reply;

pub(super) fn should_retry(policy: &RetryPolicy, response: &Result<Reply>) -> bool {
    match response {
        Ok(reply) => policy.retry_on.status_codes.contains(&reply.status),
        Err(error) => {
            policy.retry_on.network_errors
                && (error.downcast_ref::<reqwest::Error>().is_some_and(|error| {
                    error.is_timeout()
                        || error.is_connect()
                        || error.is_body()
                        || error.is_request()
                }) || error
                    .downcast_ref::<tokio::time::error::Elapsed>()
                    .is_some())
        }
    }
}

pub(super) fn randomized(value: Duration, jitter: f64) -> Duration {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    let unit = f64::from(u16::from_be_bytes([bytes[0], bytes[1]])) / f64::from(u16::MAX);
    value.mul_f64(1.0 + jitter * (unit * 2.0 - 1.0))
}

pub(super) fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    httpdate::parse_http_date(value).ok().map(|time| {
        time.duration_since(std::time::SystemTime::now())
            .unwrap_or_default()
    })
}
