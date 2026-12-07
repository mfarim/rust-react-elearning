//! Errors and how they turn into HTTP responses (`{ success: false, message }` with a status code).

use std::collections::BTreeMap;

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::common::response::ApiResponse;
use crate::common::time::now;

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 400 "Validation failed" with `{ field: message }` in `data`.
    #[error("validation failed")]
    Validation(BTreeMap<String, String>),
    /// A status with `{ success: false, message }`.
    #[error("{1}")]
    Status(StatusCode, String),
    /// A status with no body at all (401 for a missing token, 404 for a hidden file).
    #[error("empty {0}")]
    Empty(StatusCode),
    /// 429 with `Retry-After: 60`.
    #[error("{0}")]
    RateLimited(String),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected error: {0}")]
    Internal(#[from] anyhow::Error),
}

impl AppError {
    /// Invalid input (and most "not found" checks): 400.
    pub fn bad_request(message: impl Into<String>) -> Self {
        AppError::Status(StatusCode::BAD_REQUEST, message.into())
    }

    /// A business rule says no: 409.
    pub fn conflict(message: impl Into<String>) -> Self {
        AppError::Status(StatusCode::CONFLICT, message.into())
    }

    /// Not allowed: 403.
    pub fn forbidden(message: impl Into<String>) -> Self {
        AppError::Status(StatusCode::FORBIDDEN, message.into())
    }

    /// A role check failed.
    pub fn access_denied() -> Self {
        AppError::forbidden("Access Denied")
    }

    /// No valid access token: 401 with an empty body, so the frontend refreshes the token.
    pub fn unauthorized() -> Self {
        AppError::Empty(StatusCode::UNAUTHORIZED)
    }

    pub fn bad_credentials() -> Self {
        AppError::Status(StatusCode::UNAUTHORIZED, "Invalid email or password".into())
    }

    /// An unexpected failure (missing stored file, unreadable workbook): 500 with the generic message.
    pub fn runtime(message: impl Into<String>) -> Self {
        AppError::Internal(anyhow::anyhow!(message.into()))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        AppError::Internal(anyhow::anyhow!(message.into()))
    }

    pub fn optimistic_lock() -> Self {
        AppError::conflict("The data was updated by another request. Please reload and try again.")
    }
}

const GENERIC_ERROR: &str = "An unexpected error occurred. Please contact the administrator.";

fn is_integrity_violation(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db) => matches!(
            db.code().as_deref(),
            // unique, foreign key, not null, check constraint
            Some("23505") | Some("23503") | Some("23502") | Some("23514")
        ),
        _ => false,
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::Validation(errors) => {
                let body = ApiResponse {
                    success: false,
                    message: Some("Validation failed".to_string()),
                    data: Some(errors),
                    timestamp: now(),
                };
                (StatusCode::BAD_REQUEST, Json(body)).into_response()
            }
            AppError::Status(status, message) => {
                (status, Json(ApiResponse::error(message))).into_response()
            }
            AppError::Empty(status) => status.into_response(),
            AppError::RateLimited(message) => {
                let mut response = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(ApiResponse::error(message)),
                )
                    .into_response();
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
                response
            }
            AppError::Database(error) if is_integrity_violation(&error) => {
                tracing::warn!("Data integrity violation: {error}");
                (
                    StatusCode::CONFLICT,
                    Json(ApiResponse::error(
                        "The request conflicts with existing data.",
                    )),
                )
                    .into_response()
            }
            AppError::Database(error) => {
                tracing::error!("Unhandled database error: {error}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse::error(GENERIC_ERROR)),
                )
                    .into_response()
            }
            AppError::Internal(error) => {
                tracing::error!("Unhandled server error: {error:#}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse::error(GENERIC_ERROR)),
                )
                    .into_response()
            }
        }
    }
}

/// The raw JSON bodies some filters write directly (rate limit, password change), which carry
/// `"data": null` and no timestamp.
pub fn raw_error(status: StatusCode, body: serde_json::Value) -> Response {
    (status, Json(body)).into_response()
}

pub fn rate_limit_response(message: &str) -> Response {
    let mut response = raw_error(
        StatusCode::TOO_MANY_REQUESTS,
        json!({ "success": false, "message": message, "data": null }),
    );
    let headers = response.headers_mut();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    headers.insert(
        "X-RateLimit-Retry-After-Seconds",
        HeaderValue::from_static("60"),
    );
    response
}
