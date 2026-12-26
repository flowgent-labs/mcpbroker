use std::time::Duration;

use anyhow::{ensure, Context, Result};
use mcpbroker_common::{
    config::{ControllerConfig, Secrets},
    model::{
        resource::{AppliedResource, ApplyResource, KubernetesOwner},
        url,
    },
    route::response::collect_http,
};
use reqwest::{Method, Url};
use serde_json::Value;

pub(super) struct BrokerApi {
    client: reqwest::Client,
    base: Url,
    config: ControllerConfig,
    secrets: Secrets,
}

impl BrokerApi {
    pub(super) fn new(config: &ControllerConfig, secrets: &Secrets) -> Result<Self> {
        ensure!(
            config.request_timeout_seconds > 0,
            "controller API timeout must be positive"
        );
        let base = url(&config.api_url)?;
        ensure!(
            base.query().is_none(),
            "controller API URL must not contain a query"
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(config.request_timeout_seconds))
            .build()?;
        Ok(Self {
            client,
            base,
            config: config.clone(),
            secrets: secrets.clone(),
        })
    }

    pub(super) async fn apply(
        &self,
        name: &str,
        desired: ApplyResource,
    ) -> Result<AppliedResource> {
        let body = self
            .request(Method::PUT, name, serde_json::to_value(desired)?)
            .await?;
        serde_json::from_slice(&body).context("decode Broker API apply response")
    }

    pub(super) async fn delete(&self, name: &str, owner: KubernetesOwner) -> Result<()> {
        self.request(Method::DELETE, name, serde_json::to_value(owner)?)
            .await?;
        Ok(())
    }

    async fn request(&self, method: Method, name: &str, body: Value) -> Result<Vec<u8>> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid Broker API base URL"))?
            .pop_if_empty()
            .extend(["api", "resources", name]);
        let mut request = self.client.request(method, url).json(&body);
        if let Some(token) = self.token()? {
            request = request.bearer_auth(token);
        }
        let response = request.send().await?;
        let status = response.status();
        let body = collect_http(response, 64 * 1024).await?;
        if !status.is_success() {
            let error = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|body| body.get("error").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| status.to_string());
            anyhow::bail!("Broker API {status}: {error}");
        }
        Ok(body)
    }

    fn token(&self) -> Result<Option<String>> {
        let Some(token) = self.secrets.resolve_optional(&self.config.secret_ref)? else {
            return Ok(None);
        };
        let token = token.trim();
        ensure!(!token.is_empty(), "controller API token is empty");
        Ok(Some(token.into()))
    }
}
