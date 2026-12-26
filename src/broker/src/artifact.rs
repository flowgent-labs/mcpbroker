use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use anyhow::{ensure, Context, Result};
use axum::{
    body::Body,
    extract::{Query, Request},
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use mcpbroker_common::config::{ArtifactConfig, Secrets};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{fs::File, io::AsyncReadExt, sync::Semaphore};
use tokio_util::io::ReaderStream;

pub(crate) struct Artifacts {
    directory: PathBuf,
    resource: reqwest::Url,
    namespace: String,
    encode_key: EncodingKey,
    decode_key: DecodingKey,
    validation: Validation,
    ttl: i64,
    max_bytes: u64,
    downloads: Arc<Semaphore>,
}

#[derive(Deserialize)]
struct Download {
    artifact: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Claims {
    aud: String,
    name: String,
    exp: i64,
    size: u64,
    #[serde(default)]
    text: bool,
}

impl Artifacts {
    pub(crate) fn new(
        settings: &ArtifactConfig,
        secrets: &Secrets,
        instance: &str,
        resource: reqwest::Url,
    ) -> Result<Self> {
        ensure!(
            settings.directory.is_absolute()
                && !settings
                    .directory
                    .components()
                    .any(|part| part == Component::ParentDir),
            "artifact directory must be absolute and cannot contain parent traversal"
        );
        let secret = secrets.resolve(&settings.secret_ref)?;
        ensure!(
            secret.len() >= 32,
            "artifact signing key must be at least 32 bytes"
        );
        let ttl = settings.ttl.as_secs();
        ensure!(
            (1..=86_400).contains(&ttl) && settings.max_bytes > 0,
            "invalid artifact limits"
        );
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 0;
        validation.set_audience(&[instance]);
        Ok(Self {
            directory: settings.directory.clone(),
            resource,
            namespace: instance.to_owned(),
            encode_key: EncodingKey::from_secret(secret.as_bytes()),
            decode_key: DecodingKey::from_secret(secret.as_bytes()),
            validation,
            ttl: ttl as i64,
            max_bytes: settings.max_bytes,
            downloads: Arc::new(Semaphore::new(16)),
        })
    }

    pub(crate) async fn sign(
        &self,
        artifact: &mut Value,
        requested_limit: Option<u64>,
    ) -> Result<()> {
        let vm = artifact["vm_path"]
            .as_str()
            .context("relay artifact has no VM path")?;
        let path = Path::new(vm);
        ensure!(
            path.parent() == Some(self.directory.as_path()),
            "relay artifact is outside the configured directory"
        );
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid relay artifact name")?;
        let file = self.open(name).await?;
        let size = file.metadata().await?.len();
        ensure!(
            artifact["size_bytes"].as_u64() == Some(size)
                && size
                    <= self
                        .max_bytes
                        .min(requested_limit.unwrap_or(self.max_bytes)),
            "invalid relay artifact size"
        );
        let exp = chrono::Utc::now().timestamp() + self.ttl;
        let token = encode(
            &Header::new(Algorithm::HS256),
            &Claims {
                aud: self.namespace.clone(),
                name: name.to_owned(),
                exp,
                size,
                text: match path.extension().and_then(|ext| ext.to_str()) {
                    Some("log") => artifact["stream"].as_str() != Some("stdout"),
                    Some("txt") => true,
                    _ => false,
                },
            },
            &self.encode_key,
        )?;
        let mut resource = self.resource.clone();
        resource.query_pairs_mut().append_pair("artifact", &token);
        artifact["url"] = json!(resource.as_str());
        artifact["expires_at"] = json!(exp);
        Ok(())
    }

    pub(crate) async fn serve(self: Arc<Self>, request: Request, next: Next) -> Response {
        if request.uri().path() != "/mcp" || request.method() != Method::GET {
            return next.run(request).await;
        }
        let Ok(Query(Download {
            artifact: Some(token),
        })) = Query::try_from_uri(request.uri())
        else {
            return next.run(request).await;
        };
        self.download(&token, None).await
    }

    pub(crate) async fn download(&self, token: &str, name: Option<&str>) -> Response {
        if token.len() > 2048 {
            return StatusCode::NOT_FOUND.into_response();
        }
        let Ok(claims) = decode::<Claims>(token, &self.decode_key, &self.validation) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let claims = claims.claims;
        if name.is_some_and(|name| name != claims.name) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let Ok(permit) = self.downloads.clone().try_acquire_owned() else {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        };
        let Ok(file) = self.open(&claims.name).await else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if !file
            .metadata()
            .await
            .is_ok_and(|metadata| metadata.len() == claims.size)
            || claims.size > self.max_bytes
        {
            return StatusCode::NOT_FOUND.into_response();
        }
        let stream = ReaderStream::new(file.take(claims.size)).map(move |chunk| {
            let _permit = &permit;
            chunk
        });
        let content_type = if claims.text {
            "text/plain; charset=utf-8"
        } else {
            "application/octet-stream"
        };
        (
            [
                (header::CONTENT_TYPE, content_type.into()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
                (header::CONTENT_LENGTH, claims.size.to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{}\"", claims.name),
                ),
                (header::CACHE_CONTROL, "private, no-store".into()),
            ],
            Body::from_stream(stream),
        )
            .into_response()
    }

    async fn open(&self, name: &str) -> Result<File> {
        ensure!(
            !matches!(name, "" | "." | "..")
                && name.len() <= 255
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte)),
            "invalid artifact filename"
        );
        let path = self.directory.join(name);
        ensure!(
            tokio::fs::symlink_metadata(&path).await?.is_file(),
            "artifact must be a regular file"
        );
        let mut options = tokio::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
        let file = options.open(path).await?;
        ensure!(
            file.metadata().await?.is_file(),
            "artifact must be a regular file"
        );
        Ok(file)
    }
}
