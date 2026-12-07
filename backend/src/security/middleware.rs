//! The security chain, in this order:
//! rate limiting → JWT authentication → forced password change → URL authorization rules.

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::common::error::{AppError, rate_limit_response, raw_error};
use crate::modules::audit::{self, Actor};
use crate::security::client_ip;
use crate::security::principal::{Authentication, Principal, Role, UserRecord};
use crate::security::rate_limit::WINDOW;
use crate::state::AppState;

const PASSWORD_CHANGE_ALLOWED: &[&str] = &[
    "/api/v1/auth/me",
    "/api/v1/auth/change-password",
    "/api/v1/auth/logout",
    "/api/v1/auth/refresh",
    "/api/v1/auth/login",
    "/api/v1/admin/stop-impersonate",
];

fn bearer_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ")?;
    (!token.trim().is_empty()).then(|| token.to_string())
}

fn skips_rate_limit(method: &Method, path: &str) -> bool {
    method == Method::OPTIONS || path.starts_with("/health") || path.starts_with("/ws")
}

fn is_auth_endpoint(path: &str) -> bool {
    path.starts_with("/api/v1/auth/login")
        || path.starts_with("/api/v1/auth/register")
        || path.starts_with("/api/v1/auth/change-password")
}

fn is_exam_write_endpoint(path: &str) -> bool {
    path.contains("/exams/")
        && (path.ends_with("/submit") || path.ends_with("/answer") || path.ends_with("/answers"))
}

/// Ant pattern `prefix/**`: the prefix itself or anything below it.
fn matches_tree(path: &str, prefix: &str) -> bool {
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn is_public(path: &str) -> bool {
    matches_tree(path, "/api/v1/auth") || matches_tree(path, "/health") || matches_tree(path, "/ws")
}

async fn check_rate_limit(
    state: &AppState,
    method: &Method,
    path: &str,
    bearer: Option<&str>,
    client_ip: &str,
) -> Option<Response> {
    if skips_rate_limit(method, path) {
        return None;
    }
    let limits = &state.config.rate_limits;
    let client_key = || match bearer
        .and_then(|t| state.jwt.parse_access(t))
        .and_then(|c| c.user_id())
    {
        Some(id) => (format!("user:{id}"), true),
        None => (format!("ip:{client_ip}"), false),
    };
    if is_auth_endpoint(path) {
        if !state
            .limiter
            .try_acquire(&format!("api:auth:{client_ip}"), limits.auth_per_ip, WINDOW)
            .await
        {
            tracing::warn!("Rate limit [AUTH] exceeded for IP {client_ip} on {path}");
            return Some(rate_limit_response(
                "Terlalu banyak percobaan autentikasi dari alamat IP ini. Silakan tunggu 1 menit sebelum mencoba lagi.",
            ));
        }
    } else if is_exam_write_endpoint(path) {
        let (key, is_user) = client_key();
        let capacity = if is_user {
            limits.exam_per_user
        } else {
            limits.anonymous_per_ip
        };
        if !state
            .limiter
            .try_acquire(&format!("api:submit:{key}"), capacity, WINDOW)
            .await
        {
            tracing::warn!("Rate limit [EXAM SUBMIT] exceeded for {key} on {path}");
            return Some(rate_limit_response(
                "Terlalu banyak permintaan simpan jawaban dalam waktu singkat. Silakan tunggu beberapa saat.",
            ));
        }
    } else if path.starts_with("/api/v1") {
        let (key, is_user) = client_key();
        let capacity = if is_user {
            limits.api_per_user
        } else {
            limits.anonymous_per_ip
        };
        if !state
            .limiter
            .try_acquire(&format!("api:general:{key}"), capacity, WINDOW)
            .await
        {
            tracing::warn!("Rate limit [GENERAL API] exceeded for {key} on {path}");
            return Some(rate_limit_response(
                "Batas permintaan API terlampaui. Silakan kurangi frekuensi permintaan Anda.",
            ));
        }
    }
    None
}

/// Only access tokens are accepted; deactivated or deleted users lose access at once.
async fn authenticate(
    state: &AppState,
    bearer: Option<&str>,
) -> Result<Option<Principal>, AppError> {
    let Some(claims) = bearer.and_then(|t| state.jwt.parse_access(t)) else {
        return Ok(None);
    };
    let Some(user_id) = claims.user_id() else {
        return Ok(None);
    };
    let user = UserRecord::find_by_id(&state.db, user_id).await?;
    Ok(user
        .filter(|u| u.is_active)
        .map(|u| u.principal(claims.impersonator())))
}

pub async fn security_layer(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let ip = client_ip::resolve(&req);
    req.extensions_mut().insert(ClientIp(ip.clone()));

    let bearer = bearer_token(req.headers());
    let method = req.method().clone();
    let path = req.uri().path().to_string();

    if let Some(blocked) = check_rate_limit(&state, &method, &path, bearer.as_deref(), &ip).await {
        return blocked;
    }

    let principal = match authenticate(&state, bearer.as_deref()).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };

    // Forced password change for default / admin-assigned passwords (skipped in demo mode and
    // while an admin impersonates the user).
    if let Some(p) = &principal
        && !state.config.demo_mode
        && p.must_change_password
        && p.impersonator_admin_id.is_none()
        && path.starts_with("/api/")
        && !PASSWORD_CHANGE_ALLOWED.contains(&path.as_str())
    {
        return raw_error(
            StatusCode::FORBIDDEN,
            json!({
                "success": false,
                "code": "PASSWORD_CHANGE_REQUIRED",
                "message": "Anda wajib mengganti password sebelum melanjutkan.",
                "data": null
            }),
        );
    }

    // CORS preflights are answered by the CORS layer before this point.
    if !is_public(&path) {
        let Some(p) = &principal else {
            return AppError::unauthorized().into_response();
        };
        let allowed = if path == "/api/v1/admin/stop-impersonate" {
            true
        } else if matches_tree(&path, "/api/v1/admin") {
            p.has_role(Role::Admin)
        } else if matches_tree(&path, "/api/v1/teacher") {
            p.has_any(&[Role::Admin, Role::Teacher])
        } else if matches_tree(&path, "/api/v1/student") {
            p.has_any(&[Role::Admin, Role::Student])
        } else {
            true
        };
        if !allowed {
            return AppError::access_denied().into_response();
        }
    }

    // Every write an admin makes while signed in as someone else is recorded, with the outcome.
    let impersonated = principal
        .as_ref()
        .filter(|p| p.impersonator_admin_id.is_some())
        .filter(|_| !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS))
        .map(|p| Actor::of(p, &ip));
    req.extensions_mut().insert(Authentication(principal));
    let response = next.run(req).await;
    if let Some(actor) = impersonated {
        audit::record(
            &state.db,
            &actor,
            "impersonation.request",
            None,
            json!({ "method": method.as_str(), "path": path, "status": response.status().as_u16() }),
        )
        .await;
    }
    response
}

/// The resolved client IP, for handlers that need it (login rate limits).
#[derive(Clone, Debug)]
pub struct ClientIp(pub String);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<ClientIp>()
            .cloned()
            .unwrap_or(ClientIp("127.0.0.1".into())))
    }
}

/// Standard security headers on every response.
pub async fn security_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers
        .entry("x-content-type-options")
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry("x-frame-options")
        .or_insert(HeaderValue::from_static("DENY"));
    headers
        .entry("x-xss-protection")
        .or_insert(HeaderValue::from_static("0"));
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static(
            "no-cache, no-store, max-age=0, must-revalidate",
        ));
    headers
        .entry(header::PRAGMA)
        .or_insert(HeaderValue::from_static("no-cache"));
    headers
        .entry(header::EXPIRES)
        .or_insert(HeaderValue::from_static("0"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_paths_for_rate_limits_and_access() {
        assert!(is_auth_endpoint("/api/v1/auth/login"));
        assert!(!is_auth_endpoint("/api/v1/auth/refresh"));
        assert!(is_exam_write_endpoint("/api/v1/exams/attempts/5/answer"));
        assert!(is_exam_write_endpoint("/api/v1/exams/attempts/5/submit"));
        assert!(!is_exam_write_endpoint("/api/v1/exams/5/questions"));
        assert!(is_public("/api/v1/auth/refresh"));
        assert!(is_public("/ws/123/abc/websocket"));
        assert!(is_public("/health/liveness"));
        assert!(!is_public("/metrics"));
        assert!(!is_public("/api/v1/authors"));
    }
}
