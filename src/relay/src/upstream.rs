use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use reqwest::{header, StatusCode};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use mcpbroker_common::{
    auth::upstream::Credentials,
    config::{RelayApi, Secrets},
    model::{
        rpc::{id_key, JsonRpcRequest, JsonRpcResponse, RpcError},
        url,
    },
    route::mcp::{read_reply, Session, StreamableHttp},
};

const MAX_SESSION_IDS: usize = 4096;
const MAX_REPLY: usize = 8 * 1024 * 1024;

pub struct Upstreams {
    client: reqwest::Client,
    routes: BTreeMap<String, Route>,
    timeout: Duration,
}

struct Route {
    url: reqwest::Url,
    authorization: Option<(header::HeaderName, header::HeaderValue)>,
    credentials: Option<Credentials>,
    tls_client: Option<reqwest::Client>,
    strip_meta: bool,
    timeout: Option<Duration>,
    session: Mutex<Option<RelaySession>>,
}

struct RelaySession {
    transport: Session,
    used_ids: HashSet<[u8; 32]>,
}

impl Upstreams {
    pub fn new(targets: &BTreeMap<String, RelayApi>, secrets: &Secrets) -> Result<Self> {
        let timeout = Duration::from_secs(30);
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let routes = targets
            .iter()
            .map(|(name, target)| Ok((name.clone(), Route::new(target, secrets)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            client,
            routes,
            timeout,
        })
    }

    pub(crate) async fn call(
        &self,
        name: &str,
        request: JsonRpcRequest,
    ) -> std::result::Result<Value, RpcError> {
        let route = self
            .routes
            .get(name)
            .ok_or_else(|| RpcError::new(-32602, "unknown upstream"))?;
        self.call_route(name, route, request).await
    }

    pub(crate) fn endpoint(&self, name: &str) -> Option<&reqwest::Url> {
        self.routes.get(name).map(|route| &route.url)
    }

    pub(crate) async fn call_dynamic(
        &self,
        name: &str,
        endpoint: reqwest::Url,
        request: JsonRpcRequest,
    ) -> std::result::Result<Value, RpcError> {
        let route = Route {
            url: endpoint,
            authorization: None,
            credentials: None,
            tls_client: None,
            strip_meta: true,
            timeout: None,
            session: Mutex::new(None),
        };
        let result = self.call_route(name, &route, request).await;
        if let Some(session) = route.session.into_inner() {
            StreamableHttp {
                client: &self.client,
                endpoint: &route.url,
                headers: header::HeaderMap::new(),
                max_bytes: MAX_REPLY,
                timeout: None,
            }
            .close(&session.transport)
            .await;
        }
        result
    }

    async fn call_route(
        &self,
        name: &str,
        route: &Route,
        mut request: JsonRpcRequest,
    ) -> std::result::Result<Value, RpcError> {
        if route.strip_meta {
            if let Some(meta) = request.params["_meta"].as_object_mut() {
                for key in [
                    "upstream",
                    "endpoint",
                    "via",
                    "method",
                    "verify",
                    "auth",
                    "authorization",
                ] {
                    meta.remove(key);
                }
            }
        }
        match tokio::time::timeout(
            route.timeout.unwrap_or(self.timeout),
            route.call(&self.client, &request),
        )
        .await
        {
            Ok(Ok(Some(response))) => response.into_result(),
            Ok(Ok(None)) => Ok(Value::Null),
            Err(_) => Err(RpcError::new(-32000, "upstream MCP request timed out")),
            Ok(Err(error)) => {
                tracing::warn!(upstream = name, error = %error, "MCP relay upstream failed");
                Err(RpcError::new(-32000, "upstream MCP request failed"))
            }
        }
    }
}

impl Route {
    fn new(config: &RelayApi, secrets: &Secrets) -> Result<Self> {
        let name = header::HeaderName::from_bytes(config.auth_header.as_bytes())?;
        ensure!(
            !matches!(
                name.as_str(),
                "host" | "content-type" | "accept" | "mcp-session-id" | "mcp-protocol-version"
            ),
            "upstream.auth_header conflicts with the MCP transport"
        );
        let secret = secrets
            .resolve_optional(&config.secret_ref)
            .context("read relay upstream credential")?;
        let authorization = secret
            .map(|secret| -> Result<_> {
                ensure!(!secret.is_empty(), "upstream authentication value is empty");
                let mut value = header::HeaderValue::from_str(&secret)?;
                value.set_sensitive(true);
                Ok((name, value))
            })
            .transpose()?;
        Ok(Self {
            url: url(&config.endpoint)?,
            authorization,
            credentials: config.auth.clone().map(Credentials::new),
            tls_client: config
                .tls
                .as_ref()
                .map(|tls| {
                    let builder = reqwest::Client::builder()
                        .timeout(Duration::from_secs(30))
                        .redirect(reqwest::redirect::Policy::none());
                    Ok::<_, anyhow::Error>(tls.configure(builder)?.build()?)
                })
                .transpose()?,
            strip_meta: config.strip_meta.unwrap_or(true),
            timeout: config.timeout,
            session: Mutex::new(None),
        })
    }

    async fn call(
        &self,
        client: &reqwest::Client,
        request: &JsonRpcRequest,
    ) -> Result<Option<JsonRpcResponse>> {
        let client = self.tls_client.as_ref().unwrap_or(client);
        let mut headers = match &self.credentials {
            Some(credentials) => credentials.headers(client).await?,
            None => header::HeaderMap::new(),
        };
        if let Some((name, value)) = &self.authorization {
            headers.insert(name.clone(), value.clone());
        }
        let transport = StreamableHttp {
            client,
            endpoint: &self.url,
            headers,
            max_bytes: MAX_REPLY,
            timeout: None,
        };
        let mut session = self.session.lock().await;
        let request_key = request
            .id
            .as_ref()
            .and_then(id_key)
            .map(|key| <[u8; 32]>::from(Sha256::digest(key)));
        if let Some(current) = session.as_ref() {
            if request_key.is_some_and(|key| {
                current.used_ids.contains(&key) || current.used_ids.len() >= MAX_SESSION_IDS
            }) {
                transport.close(&current.transport).await;
                *session = None;
            }
        }
        for _ in 0..2 {
            if session.is_none() {
                *session = Some(RelaySession {
                    transport: transport.initialize("mcpbroker-relay").await?,
                    used_ids: HashSet::new(),
                });
            }
            let current = session.as_mut().expect("upstream session initialized");
            if let Some(key) = request_key {
                current.used_ids.insert(key);
            }
            let response = transport.post(request, Some(&current.transport)).await?;
            if response.status() == StatusCode::NOT_FOUND && current.transport.id.is_some() {
                *session = None;
                continue;
            }
            return read_reply(response, request.id.as_ref(), MAX_REPLY).await;
        }
        anyhow::bail!("upstream MCP session expired")
    }
}
