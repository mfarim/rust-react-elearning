//! Reads a `multipart/form-data` body into named parts (files and text fields).

use std::collections::HashMap;

use axum::extract::{FromRequest, Multipart, Request};

use crate::common::error::AppError;
use crate::storage::UploadedFile;

#[derive(Default, Debug)]
pub struct Form {
    parts: HashMap<String, UploadedFile>,
}

impl Form {
    /// A file part. A part without a file name counts as "no file".
    pub fn file(&self, name: &str) -> Option<&UploadedFile> {
        self.parts.get(name).filter(|p| {
            p.file_name
                .as_deref()
                .map(|n| !n.is_empty())
                .unwrap_or(false)
        })
    }

    /// A text part (or a JSON blob such as the materials `data` part).
    pub fn text(&self, name: &str) -> Option<String> {
        self.parts
            .get(name)
            .map(|p| String::from_utf8_lossy(&p.bytes).to_string())
    }
}

impl<S: Send + Sync> FromRequest<S> for Form {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let mut multipart = Multipart::from_request(req, state).await.map_err(|e| {
            AppError::bad_request(format!("Invalid multipart request: {}", e.body_text()))
        })?;
        let mut form = Form::default();
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|e| AppError::bad_request(format!("Invalid multipart request: {e}")))?
        {
            let Some(name) = field.name().map(str::to_string) else {
                continue;
            };
            let file_name = field.file_name().map(str::to_string);
            let content_type = field.content_type().map(str::to_string);
            let bytes = field
                .bytes()
                .await
                .map_err(|e| AppError::bad_request(format!("Invalid multipart request: {e}")))?;
            form.parts.entry(name).or_insert(UploadedFile {
                file_name,
                content_type,
                bytes,
            });
        }
        Ok(form)
    }
}
