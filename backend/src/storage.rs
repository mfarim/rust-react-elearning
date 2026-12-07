//! Uploaded files on local disk (one instance) or in S3 / MinIO (several instances).

use std::path::{Component, Path as FsPath};
use std::sync::Arc;

use bytes::Bytes;
use object_store::aws::AmazonS3Builder;
use object_store::local::LocalFileSystem;
use object_store::path::Path;
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};

use crate::common::error::{AppError, AppResult};
use crate::config::{Config, StorageType};

const ALLOWED_EXTENSIONS: &[&str] = &[
    ".pdf", ".docx", ".doc", ".xlsx", ".xls", ".pptx", ".ppt", ".txt", ".csv", ".jpg", ".jpeg",
    ".png", ".webp", ".gif", ".zip", ".rar", ".7z", ".mp3", ".wav", ".ogg", ".mp4", ".webm",
];

const BLOCKED_EXTENSIONS: &[&str] = &[
    ".html", ".htm", ".xhtml", ".svg", ".xml", ".jsp", ".jspx", ".php", ".phtml", ".exe", ".bat",
    ".cmd", ".sh", ".bash", ".ps1", ".vbs", ".js", ".mjs", ".jar", ".war", ".py", ".cgi", ".dll",
    ".so",
];

/// An uploaded multipart file, read into memory (uploads are capped at 50 MB).
#[derive(Clone, Debug)]
pub struct UploadedFile {
    pub file_name: Option<String>,
    pub content_type: Option<String>,
    pub bytes: Bytes,
}

impl UploadedFile {
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn size(&self) -> usize {
        self.bytes.len()
    }
}

pub struct Storage {
    store: Arc<dyn ObjectStore>,
}

/// Rejects keys that could leave the upload directory (`..`, absolute paths, backslashes).
pub fn validate_key(key: &str) -> AppResult<()> {
    if key.trim().is_empty() {
        return Err(AppError::bad_request("File path is required"));
    }
    if key.contains('\\') || key.starts_with('/') {
        return Err(AppError::forbidden(format!("Invalid file path: {key}")));
    }
    let mut depth: i32 = 0;
    for component in FsPath::new(key).components() {
        match component {
            Component::ParentDir => depth -= 1,
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            _ => depth = -1,
        }
        if depth < 0 {
            return Err(AppError::forbidden(format!(
                "Access to path outside upload directory is forbidden: {key}"
            )));
        }
    }
    if depth == 0 {
        return Err(AppError::forbidden(format!(
            "Access to path outside upload directory is forbidden: {key}"
        )));
    }
    Ok(())
}

/// Normalises `a/./b/../c` to `a/c` (keys were validated first).
fn normalize(key: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in key.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// Normalises the original file name: backslashes become slashes.
fn clean_file_name(name: &str) -> String {
    name.replace('\\', "/")
}

pub fn extension_of(name: &str) -> String {
    name.rfind('.')
        .map(|i| name[i..].to_lowercase())
        .unwrap_or_default()
}

impl Storage {
    pub fn from_config(config: &Config) -> anyhow::Result<Self> {
        let store: Arc<dyn ObjectStore> = match config.storage_type {
            StorageType::Local => {
                std::fs::create_dir_all(&config.upload_dir).map_err(|e| {
                    anyhow::anyhow!(
                        "Could not create the upload directory {}: {e}",
                        config.upload_dir
                    )
                })?;
                Arc::new(LocalFileSystem::new_with_prefix(&config.upload_dir)?)
            }
            StorageType::S3 => {
                let s3 = &config.s3;
                if s3.bucket.trim().is_empty() {
                    anyhow::bail!("app.storage.s3.bucket is required when app.storage.type=s3");
                }
                let mut builder = AmazonS3Builder::from_env()
                    .with_bucket_name(&s3.bucket)
                    .with_region(&s3.region)
                    .with_virtual_hosted_style_request(!s3.path_style);
                if let Some(endpoint) = &s3.endpoint {
                    builder = builder
                        .with_endpoint(endpoint)
                        .with_allow_http(endpoint.starts_with("http://"));
                }
                if let (Some(key), Some(secret)) = (&s3.access_key, &s3.secret_key) {
                    builder = builder
                        .with_access_key_id(key)
                        .with_secret_access_key(secret);
                }
                tracing::info!(
                    "Using S3 storage: bucket={}, region={}, endpoint={}",
                    s3.bucket,
                    s3.region,
                    s3.endpoint.as_deref().unwrap_or("AWS default")
                );
                Arc::new(builder.build()?)
            }
        };
        Ok(Storage { store })
    }

    pub fn in_memory() -> Self {
        Storage {
            store: Arc::new(object_store::memory::InMemory::new()),
        }
    }

    /// Stores the file under `<sub_directory>/<uuid><ext>` and returns that key.
    pub async fn store_file(&self, file: &UploadedFile, sub_directory: &str) -> AppResult<String> {
        let original = clean_file_name(file.file_name.as_deref().unwrap_or(""));
        if original.contains("..") {
            return Err(AppError::bad_request(format!(
                "Filename contains invalid path sequence {original}"
            )));
        }
        let extension = extension_of(&original);
        if extension.is_empty()
            || !ALLOWED_EXTENSIONS.contains(&extension.as_str())
            || BLOCKED_EXTENSIONS.contains(&extension.as_str())
        {
            return Err(AppError::bad_request(format!(
                "File type not allowed ({extension}). Only safe documents and media formats are permitted."
            )));
        }
        let has_sub = !sub_directory.trim().is_empty();
        if has_sub {
            validate_key(sub_directory)?;
        }
        let file_name = format!("{}{}", uuid::Uuid::new_v4(), extension);
        let key = if has_sub {
            format!("{sub_directory}/{file_name}")
        } else {
            file_name.clone()
        };
        validate_key(&key)?;
        self.store
            .put(
                &Path::from(normalize(&key)),
                PutPayload::from_bytes(file.bytes.clone()),
            )
            .await
            .map_err(|e| {
                AppError::internal(format!(
                    "Could not store file {file_name}. Please try again! {e}"
                ))
            })?;
        Ok(key)
    }

    pub async fn load(&self, key: &str) -> AppResult<Bytes> {
        validate_key(key)?;
        let path = Path::from(normalize(key));
        let result = self
            .store
            .get(&path)
            .await
            .map_err(|e| AppError::runtime(format!("File not found {key}: {e}")))?;
        result
            .bytes()
            .await
            .map_err(|e| AppError::runtime(format!("File not found {key}: {e}")))
    }

    /// Best effort: a leftover file is not worth failing the request.
    pub async fn delete(&self, key: Option<&str>) {
        let Some(key) = key.filter(|k| !k.trim().is_empty()) else {
            return;
        };
        if validate_key(key).is_err() {
            return;
        }
        if let Err(e) = self.store.delete(&Path::from(normalize(key))).await {
            tracing::warn!("Could not delete {key}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_outside_the_upload_directory() {
        assert!(validate_key("materials/a.pdf").is_ok());
        assert!(validate_key("materials/../a.pdf").is_ok());
        assert!(validate_key("../etc/passwd").is_err());
        assert!(validate_key("materials/../../x").is_err());
        assert!(validate_key("/etc/passwd").is_err());
        assert!(validate_key("a\\b").is_err());
        assert!(validate_key(" ").is_err());
        assert_eq!(normalize("materials/./x/../a.pdf"), "materials/a.pdf");
    }

    #[tokio::test]
    async fn stores_allowed_files_and_rejects_scripts() {
        let storage = Storage::in_memory();
        let pdf = UploadedFile {
            file_name: Some("Materi 1.PDF".into()),
            content_type: None,
            bytes: Bytes::from_static(b"%PDF"),
        };
        let key = storage.store_file(&pdf, "materials").await.unwrap();
        assert!(key.starts_with("materials/") && key.ends_with(".pdf"));
        assert_eq!(
            storage.load(&key).await.unwrap(),
            Bytes::from_static(b"%PDF")
        );
        storage.delete(Some(&key)).await;
        assert!(storage.load(&key).await.is_err());

        let html = UploadedFile {
            file_name: Some("x.html".into()),
            content_type: None,
            bytes: Bytes::from_static(b"<p>"),
        };
        assert!(storage.store_file(&html, "materials").await.is_err());
        let none = UploadedFile {
            file_name: Some("README".into()),
            content_type: None,
            bytes: Bytes::from_static(b"x"),
        };
        assert!(storage.store_file(&none, "").await.is_err());
    }
}
