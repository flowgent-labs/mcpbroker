use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use axum::{
    body::{self, Bytes},
    extract::{FromRequest, Multipart, Query, Request},
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use futures::{stream, StreamExt};
use mcpbroker_common::{
    config::{ArtifactConfig, SecretConfig},
    route::request::origin_allowed,
};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncReadExt, AsyncWriteExt},
};
use uuid::Uuid;

use crate::artifact::Artifacts;

pub(crate) struct Tfs {
    upload_dir: PathBuf,
    download_dir: PathBuf,
    downloads: Artifacts,
    base: Url,
    prefix: String,
    ttl: Duration,
    limit: usize,
    allowed_origins: Vec<String>,
}

pub(crate) struct Upload {
    pub(crate) name: String,
    pub(crate) bytes: Bytes,
    path: PathBuf,
}

#[derive(Deserialize)]
struct Download {
    token: Option<String>,
}

impl Tfs {
    pub(crate) async fn new(
        settings: &ArtifactConfig,
        secrets: &SecretConfig,
        instance: &str,
        public: Url,
        allowed_origins: Vec<String>,
    ) -> Result<Arc<Self>> {
        ensure!(
            settings.directory.is_absolute()
                && !settings
                    .directory
                    .components()
                    .any(|part| part == Component::ParentDir),
            "TFS directory must be absolute without parent traversal"
        );
        let instance_dir = settings.directory.join(instance);
        let upload_dir = instance_dir.join("upload");
        let download_dir = instance_dir.join("download");
        for directory in [&upload_dir, &download_dir] {
            fs::create_dir_all(directory).await?;
            ensure!(
                fs::symlink_metadata(directory).await?.is_dir(),
                "invalid TFS directory"
            );
        }
        let upload_dir = upload_dir.canonicalize()?;
        let download_dir = download_dir.canonicalize()?;
        let mut base = public;
        let path = base.path().trim_end_matches('/');
        let prefix = if path == "/mcp" {
            String::new()
        } else {
            path.to_owned()
        };
        base.set_path(&format!("{prefix}/_/tfs/download"));
        base.set_query(None);
        let mut download_settings = settings.clone();
        download_settings.directory = download_dir.clone();
        let tfs = Arc::new(Self {
            downloads: Artifacts::new(
                &download_settings,
                secrets,
                &format!("{instance}-tfs"),
                base.clone(),
            )?,
            upload_dir,
            download_dir,
            base,
            prefix,
            ttl: settings.ttl,
            limit: usize::try_from(settings.max_bytes)?,
            allowed_origins,
        });
        let state = Arc::downgrade(&tfs);
        let interval = settings.ttl.min(Duration::from_secs(60));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(tfs) = state.upgrade() else { break };
                for directory in [&tfs.upload_dir, &tfs.download_dir] {
                    if let Err(error) = clean(directory, tfs.ttl).await {
                        tracing::warn!(%error, "clean TFS files");
                    }
                }
            }
        });
        Ok(tfs)
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    pub(crate) async fn upload(&self, name: &str, request: Request) -> Response {
        if !origin_allowed(request.headers(), &self.allowed_origins) {
            return StatusCode::FORBIDDEN.into_response();
        }
        if !valid_name(name) {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let multipart = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("multipart/form-data"));
        let bytes = if multipart {
            match multipart_file(request, self.limit).await {
                Ok(bytes) => bytes,
                Err(status) => return status.into_response(),
            }
        } else {
            match body::to_bytes(request.into_body(), self.limit).await {
                Ok(bytes) => bytes,
                Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            }
        };
        let path = self.upload_dir.join(name);
        if let Err(error) = publish(&path, &bytes).await {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                return StatusCode::CONFLICT.into_response();
            }
            tracing::warn!(%error, "stage TFS upload");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let uri = Url::from_file_path(path).expect("absolute upload directory");
        (
            StatusCode::CREATED,
            Json(json!({
                "status": "ok",
                "path": uri.as_str(),
                "download_url": self.download_url(name).as_str(),
                "size": bytes.len()
            })),
        )
            .into_response()
    }

    pub(crate) async fn serve_signed(&self, request: Request, next: Next) -> Response {
        if request.method() == Method::GET {
            let path = request.uri().path();
            let name = path
                .strip_prefix("/_/tfs/download/")
                .or_else(|| path.strip_prefix("/mcp/_/tfs/download/"));
            if let (Some((tool, name)), Ok(Query(Download { token: Some(token) }))) = (
                name.and_then(|path| path.split_once('/'))
                    .filter(|(tool, name)| valid_name(tool) && valid_name(name)),
                Query::try_from_uri(request.uri()),
            ) {
                let key = format!("{tool}--{name}");
                return self.downloads.download(&token, Some(&key)).await;
            }
        }
        next.run(request).await
    }

    pub(crate) async fn download_upload(&self, name: &str) -> Response {
        if !valid_name(name) {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let path = self.upload_dir.join(name);
        let Ok(bytes) = read_file(&path, self.limit, self.ttl).await else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let content = stream::once(async { Ok::<_, std::io::Error>(bytes) });
        let consumed = stream::once(async move {
            let _ = fs::remove_file(&path).await;
            None
        })
        .filter_map(std::future::ready);
        (
            [(header::CONTENT_TYPE, "application/octet-stream")],
            axum::body::Body::from_stream(content.chain(consumed)),
        )
            .into_response()
    }

    pub(crate) async fn uploaded_file(&self, reference: &str) -> Result<Upload> {
        let uri = Url::parse(
            reference
                .strip_prefix('@')
                .context("file reference must start with @")?,
        )?;
        let path = uri
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("expected a staged TFS file URI"))?;
        let name = path
            .file_name()
            .and_then(|part| part.to_str())
            .context("invalid TFS filename")?;
        ensure!(
            path.parent() == Some(&self.upload_dir) && valid_name(name),
            "file is outside the TFS upload directory"
        );
        let bytes = read_file(&path, self.limit, self.ttl).await?;
        Ok(Upload {
            name: name.to_owned(),
            bytes,
            path,
        })
    }

    pub(crate) async fn publish_download(
        &self,
        tool: &str,
        bytes: &[u8],
        content_type: &str,
    ) -> Result<Value> {
        ensure!(
            bytes.len() <= self.limit,
            "TFS download exceeds its size limit"
        );
        ensure!(valid_name(tool), "invalid TFS tool name");
        let now = chrono::Utc::now();
        let name = format!("2_{}.bin", now.format("%Y%m%dT%H%M%S%9f%z"));
        let path = self.download_dir.join(format!("{tool}--{name}"));
        publish(&path, bytes).await?;
        let mut artifact = json!({"vm_path":path.to_string_lossy(), "size_bytes":bytes.len()});
        if let Err(error) = self.downloads.sign(&mut artifact, None).await {
            let _ = fs::remove_file(&path).await;
            return Err(error);
        }
        let signed = Url::parse(
            artifact["url"]
                .as_str()
                .context("missing signed download URL")?,
        )?;
        let token = signed
            .query_pairs()
            .find(|(key, _)| key == "artifact")
            .context("missing download token")?
            .1;
        let mut url = self.download_url(&format!("{tool}/{name}"));
        url.query_pairs_mut().append_pair("token", &token);
        Ok(json!({
            "kind": "dl.tfs.mcpfather.com/v1", "name": name, "url": url.as_str(),
            "size": bytes.len(), "type": content_type, "sha1": format!("{:x}", Sha1::digest(bytes)),
            "createdAt": now.to_rfc3339(),
        }))
    }

    fn download_url(&self, name: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(&format!("{}/_/tfs/download/{name}", self.prefix));
        url
    }
}

impl Upload {
    pub(crate) async fn consume(&self) {
        if let Err(error) = fs::remove_file(&self.path).await {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "remove forwarded TFS upload");
            }
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 160
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
}

async fn multipart_file(request: Request, limit: usize) -> Result<Bytes, StatusCode> {
    let mut body = Multipart::from_request(request, &())
        .await
        .map_err(|error| error.into_response().status())?;
    while let Some(mut field) = body.next_field().await.map_err(|error| error.status())? {
        if field.name() != Some("file") {
            continue;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(|error| error.status())? {
            if chunk.len() > limit.saturating_sub(bytes.len()) {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(Bytes::from(bytes));
    }
    Err(StatusCode::BAD_REQUEST)
}

async fn publish(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let staging = path.with_file_name(format!(".pending-{}", Uuid::now_v7()));
    let result = async {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&staging).await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        fs::hard_link(&staging, path).await
    }
    .await;
    let _ = fs::remove_file(&staging).await;
    result
}

async fn read_file(path: &Path, limit: usize, ttl: Duration) -> Result<Bytes> {
    ensure!(
        fs::symlink_metadata(path).await?.is_file(),
        "TFS entry must be a regular file"
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    let file: File = options.open(path).await?;
    let metadata = file.metadata().await?;
    ensure!(
        metadata.is_file() && metadata.len() <= limit as u64,
        "invalid TFS entry"
    );
    ensure!(
        metadata.modified()?.elapsed().unwrap_or_default() < ttl,
        "TFS entry expired"
    );
    let mut bytes = Vec::new();
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .await?;
    ensure!(bytes.len() <= limit, "TFS entry exceeds its size limit");
    Ok(Bytes::from(bytes))
}

async fn clean(directory: &Path, ttl: Duration) -> std::io::Result<()> {
    let mut entries = fs::read_dir(directory).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_type().await?.is_file()
            && entry
                .metadata()
                .await?
                .modified()?
                .elapsed()
                .is_ok_and(|age| age >= ttl)
        {
            let _ = fs::remove_file(entry.path()).await;
        }
    }
    Ok(())
}
