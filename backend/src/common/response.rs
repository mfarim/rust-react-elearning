//! The JSON envelope every endpoint returns: `{ success, message, data, timestamp }`.
//! `data` is left out when it is empty.

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDateTime;
use serde::Serialize;

use crate::common::time::now;

#[derive(Serialize)]
pub struct ApiResponse<T: Serialize> {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    pub timestamp: NaiveDateTime,
}

impl<T: Serialize> ApiResponse<T> {
    pub fn success(data: T, message: impl Into<String>) -> Self {
        ApiResponse {
            success: true,
            message: Some(message.into()),
            data: Some(data),
            timestamp: now(),
        }
    }
}

impl ApiResponse<()> {
    pub fn message_only(message: impl Into<String>) -> Self {
        ApiResponse {
            success: true,
            message: Some(message.into()),
            data: None,
            timestamp: now(),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        ApiResponse {
            success: false,
            message: Some(message.into()),
            data: None,
            timestamp: now(),
        }
    }
}

/// A finished HTTP response: status, extra headers and the JSON envelope.
pub struct Reply<T: Serialize> {
    status: StatusCode,
    headers: HeaderMap,
    body: ApiResponse<T>,
}

impl<T: Serialize> Reply<T> {
    pub fn ok(data: T, message: &str) -> Self {
        Reply {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: ApiResponse::success(data, message),
        }
    }

    pub fn created(data: T, message: &str) -> Self {
        Reply {
            status: StatusCode::CREATED,
            headers: HeaderMap::new(),
            body: ApiResponse::success(data, message),
        }
    }

    pub fn with_cookie(mut self, cookie: String) -> Self {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            self.headers.append(header::SET_COOKIE, value);
        }
        self
    }
}

impl Reply<()> {
    /// `{ success: true, message }` without `data`.
    pub fn done(message: &str) -> Self {
        Reply {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: ApiResponse::message_only(message),
        }
    }
}

impl<T: Serialize> IntoResponse for Reply<T> {
    fn into_response(self) -> Response {
        (self.status, self.headers, Json(self.body)).into_response()
    }
}
