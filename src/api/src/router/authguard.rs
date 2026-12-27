use std::{sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use authguard_sdk_rust::sdk::authz::{AuthguardAuthzClient, HttpHeaderAccessFilter};
use axum::{
    extract::{OriginalUri, Path, Request, State},
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use mcpbroker_common::{
    auth::oidc::{self, Authenticator, Identity},
    config::{AuthGuardIntegration, HttpRoleConfig, Secrets},
    model::{url, validate_name},
    route::{request::read_body, response::collect_http},
};
use serde_json::{json, Map};

#[derive(Clone)]
pub(super) struct ManagementAuth {
    oidc: Arc<Authenticator>,
    gateway: Option<HttpHeaderAccessFilter>,
}

impl ManagementAuth {
    pub(super) fn new(
        oidc: Arc<Authenticator>,
        integration: &AuthGuardIntegration,
    ) -> Result<Self> {
        let gateway = if integration.enabled {
            validate_name(&integration.application_id)?;
            Some(
                AuthguardAuthzClient::from_env()?
                    .for_application(&integration.application_id)?
                    .for_http_filter(),
            )
        } else {
            None
        };
        Ok(Self { oidc, gateway })
    }
}

pub(super) async fn authenticate(
    State(auth): State<ManagementAuth>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(gateway) = auth.gateway else {
        return oidc::authenticate(State(auth.oidc), request, next).await;
    };
    if let Ok(scope) = gateway.enter_headers(request.headers()).await {
        if let Some(access) = scope.request_access() {
            let path = request
                .extensions()
                .get::<OriginalUri>()
                .map_or_else(|| request.uri().path(), |uri| uri.0.path());
            if path.starts_with("/auth/management/api/") && access.action != "mcpbroker.iam.manage"
            {
                return StatusCode::FORBIDDEN.into_response();
            }
            let mut claims = Map::new();
            claims.insert("sub".into(), json!(access.principal_id));
            request.extensions_mut().insert(Identity(claims));
            return next.run(request).await;
        }
    }
    (
        StatusCode::UNAUTHORIZED,
        "AuthGuard gateway authorization is required",
    )
        .into_response()
}

#[derive(Clone)]
pub(super) struct ManagementProxy {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    token: String,
    limits: HttpRoleConfig,
}

impl ManagementProxy {
    pub(super) fn new(
        settings: &AuthGuardIntegration,
        limits: HttpRoleConfig,
        secrets: &Secrets,
    ) -> Result<Option<Self>> {
        if !settings.enabled || settings.management_url.is_empty() {
            return Ok(None);
        }
        let endpoint = url(&settings.management_url)?;
        ensure!(
            endpoint.scheme() == "https" && endpoint.query().is_none(),
            "AuthGuard management URL must use HTTPS without query parameters"
        );
        let token = secrets.resolve(&settings.management_secret_ref)?;
        ensure!(
            !token.trim().is_empty(),
            "AuthGuard management secret is empty"
        );
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15));
        if let Some(ca) = secrets.resolve_optional(&settings.management_ca_secret_ref)? {
            builder = builder.add_root_certificate(reqwest::Certificate::from_pem(ca.as_bytes())?);
        }
        Ok(Some(Self {
            client: builder.build()?,
            endpoint,
            token,
            limits,
        }))
    }
}

pub(super) async fn management(
    State(proxy): State<ManagementProxy>,
    Path(path): Path<String>,
    request: Request,
) -> Response {
    // The remote owns the API paths, while this service chooses the authority and credential.
    let segments: Vec<_> = path.split('/').collect();
    if segments.iter().any(|segment| {
        segment.is_empty()
            || *segment == "."
            || *segment == ".."
            || segment.contains(['\\', '%'])
            || segment.chars().any(char::is_control)
    }) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let (parts, body) = request.into_parts();
    if !matches!(
        parts.method,
        Method::GET | Method::HEAD | Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let body = match read_body(body, proxy.limits.max_message_bytes, proxy.limits.timeout).await {
        Ok(body) => body,
        Err(status) => return status.into_response(),
    };
    let result = async {
        let mut endpoint = proxy.endpoint.clone();
        endpoint
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid AuthGuard endpoint"))?
            .pop_if_empty()
            .extend(segments);
        endpoint.set_query(parts.uri.query());
        let mut outbound = proxy
            .client
            .request(parts.method, endpoint)
            .bearer_auth(proxy.token)
            .body(body);
        if let Some(content_type) = parts.headers.get(header::CONTENT_TYPE) {
            outbound = outbound.header(header::CONTENT_TYPE, content_type);
        }
        let response = outbound
            .send()
            .await
            .context("query AuthGuard management API")?;
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .cloned()
            .unwrap_or_else(|| header::HeaderValue::from_static("application/json"));
        let body = collect_http(response, proxy.limits.response_max_message_bytes).await?;
        Ok::<_, anyhow::Error>(
            (
                status,
                [
                    (header::CONTENT_TYPE, content_type),
                    (
                        header::CACHE_CONTROL,
                        header::HeaderValue::from_static("no-store"),
                    ),
                ],
                body,
            )
                .into_response(),
        )
    }
    .await;
    result.unwrap_or_else(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "AuthGuard management service is unavailable",
        )
            .into_response()
    })
}
