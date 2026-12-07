//! `/api/v1/auth/**` (login, refresh, logout, password change, registration, profile) and impersonation.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::common::error::{AppError, AppResult};
use crate::common::lookup::{hash_password, role_id, verify_password};
use crate::common::response::Reply;
use crate::common::validation::{ValidJson, Validate, Validator};
use crate::modules::audit::{self, Actor};
use crate::security::cookies::{COOKIE_NAME, read_cookie};
use crate::security::middleware::ClientIp;
use crate::security::principal::{Principal, ROLE_ADMIN, ROLE_STUDENT, Role, UserRecord};
use crate::security::rate_limit::WINDOW;
use crate::state::AppState;

const FORBIDDEN_PASSWORDS: &[&str] = &["password", "Student@123", "Teacher@123"];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/change-password", post(change_password))
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/admin/impersonate/{user_id}", post(impersonate))
        .route("/api/v1/admin/stop-impersonate", post(stop_impersonate))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub email: Option<String>,
    pub password: Option<String>,
}

impl Validate for LoginRequest {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("email", &self.email, "Email is required");
        v.email("email", &self.email, "Invalid email format");
        v.not_blank("password", &self.password, "Password is required");
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordRequest {
    pub current_password: Option<String>,
    pub new_password: Option<String>,
}

impl Validate for ChangePasswordRequest {
    fn validate(&self, v: &mut Validator) {
        v.not_blank(
            "currentPassword",
            &self.current_password,
            "Current password is required",
        );
        v.size(
            "newPassword",
            &self.new_password,
            8,
            72,
            "Password must be between 8 and 72 characters",
        );
        v.not_blank(
            "newPassword",
            &self.new_password,
            "New password is required",
        );
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterRequest {
    pub name: Option<String>,
    pub email: Option<String>,
    pub password: Option<String>,
    pub phone: Option<String>,
}

impl Validate for RegisterRequest {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("name", &self.name, "Name is required");
        v.not_blank("email", &self.email, "Email is required");
        v.email("email", &self.email, "Invalid email format");
        v.size(
            "password",
            &self.password,
            8,
            72,
            "Password must be between 8 and 72 characters",
        );
        v.not_blank("password", &self.password, "Password is required");
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RefreshTokenRequest {
    refresh_token: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AuthResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(skip)]
    pub refresh_token: Option<String>,
    pub user_id: i64,
    pub name: String,
    pub email: String,
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impersonator_admin_id: Option<i64>,
    pub must_change_password: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UserProfileResponse {
    id: i64,
    name: String,
    email: String,
    phone: Option<String>,
    roles: Vec<String>,
    teacher_id: Option<i64>,
    student_id: Option<i64>,
    classroom_id: Option<i64>,
    classroom_name: Option<String>,
    impersonated: bool,
    must_change_password: bool,
}

/// Access + refresh tokens; the refresh jti is registered in Redis.
async fn issue_tokens(state: &AppState, principal: &Principal) -> AppResult<(String, String)> {
    let access = state
        .jwt
        .access_token(principal)
        .map_err(AppError::Internal)?;
    let (refresh, jti) = state
        .jwt
        .refresh_token(principal)
        .map_err(AppError::Internal)?;
    state
        .refresh_store
        .store(&jti, principal.id, state.jwt.refresh_ttl())
        .await
        .map_err(|e| AppError::internal(format!("Redis unavailable: {e}")))?;
    Ok((access, refresh))
}

fn must_change(state: &AppState, principal: &Principal) -> bool {
    !state.config.demo_mode
        && principal.must_change_password
        && principal.impersonator_admin_id.is_none()
}

async fn auth_response(
    state: &AppState,
    principal: &Principal,
    must_change_password: bool,
) -> AppResult<AuthResponse> {
    let (access, refresh) = issue_tokens(state, principal).await?;
    Ok(AuthResponse {
        access_token: Some(access),
        refresh_token: Some(refresh),
        user_id: principal.id,
        name: principal.name.clone(),
        email: principal.email.clone(),
        roles: principal.roles.clone(),
        impersonator_admin_id: principal.impersonator_admin_id,
        must_change_password,
    })
}

/// Moves the refresh token from the body into the httpOnly cookie.
fn respond(state: &AppState, auth: AuthResponse, message: &str) -> Reply<AuthResponse> {
    let cookie = auth
        .refresh_token
        .as_deref()
        .filter(|t| !t.is_empty())
        .map(|t| state.cookies.issue(t));
    let reply = Reply::ok(auth, message);
    match cookie {
        Some(c) => reply.with_cookie(c),
        None => reply,
    }
}

async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ValidJson(req): ValidJson<LoginRequest>,
) -> AppResult<Reply<AuthResponse>> {
    let email = req.email.unwrap_or_default();
    let password = req.password.unwrap_or_default();
    let limits = &state.config.rate_limits;
    if !ip.is_empty()
        && !state
            .limiter
            .try_acquire(&format!("login:ip:{ip}"), limits.login_per_ip, WINDOW)
            .await
    {
        tracing::warn!("Login rate limit exceeded for IP: {ip}");
        return Err(AppError::RateLimited(
            "Terlalu banyak percobaan login dari alamat IP ini. Silakan tunggu 1 menit sebelum mencoba lagi.".into(),
        ));
    }
    let email_key = format!("login:email:{}", email.trim().to_lowercase());
    if !email.trim().is_empty()
        && !state
            .limiter
            .try_acquire(&email_key, limits.login_per_email, WINDOW)
            .await
    {
        tracing::warn!("Login rate limit exceeded for email: {email}");
        return Err(AppError::RateLimited(
            "Terlalu banyak percobaan login gagal untuk akun ini. Silakan tunggu 1 menit sebelum mencoba lagi.".into(),
        ));
    }

    // Unknown users and disabled accounts get the same answer as a wrong password (no account enumeration).
    let failed = |reason: &'static str| {
        let state = state.clone();
        let actor = Actor::anonymous(&email, &ip);
        async move {
            audit::record(
                &state.db,
                &actor,
                "auth.login.failed",
                None,
                json!({ "reason": reason }),
            )
            .await;
            AppError::bad_credentials()
        }
    };
    let Some(user) = UserRecord::find_by_email(&state.db, &email).await? else {
        return Err(failed("unknown_email").await);
    };
    if !user.is_active {
        return Err(failed("inactive_account").await);
    }
    let hash = user.password.clone();
    let candidate = password.clone();
    let matches = tokio::task::spawn_blocking(move || verify_password(&candidate, &hash))
        .await
        .unwrap_or(false);
    if !matches {
        return Err(failed("wrong_password").await);
    }
    let principal = user.principal(None);
    let auth = auth_response(&state, &principal, must_change(&state, &principal)).await?;
    state.limiter.reset(&email_key).await;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "auth.login.succeeded",
        None,
        json!({}),
    )
    .await;
    Ok(respond(&state, auth, "Login successful"))
}

fn refresh_token_from(headers: &HeaderMap, body: &Bytes) -> Option<String> {
    read_cookie(headers, COOKIE_NAME).or_else(|| {
        serde_json::from_slice::<RefreshTokenRequest>(body)
            .ok()
            .and_then(|b| b.refresh_token)
    })
}

async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Reply<AuthResponse>> {
    let token = refresh_token_from(&headers, &body);
    // Any invalid refresh token gets the generic credentials message.
    let claims = token
        .and_then(|t| state.jwt.parse_refresh(&t))
        .ok_or_else(AppError::bad_credentials)?;
    let user_id = claims.user_id().ok_or_else(AppError::bad_credentials)?;
    let consumed = state
        .refresh_store
        .consume(claims.jti.as_deref().unwrap_or_default(), user_id)
        .await
        .map_err(|e| AppError::internal(format!("Redis unavailable: {e}")))?;
    if !consumed {
        return Err(AppError::bad_credentials());
    }
    let user = UserRecord::find_by_id(&state.db, user_id)
        .await?
        .ok_or_else(AppError::bad_credentials)?;
    if !user.is_active {
        return Err(AppError::forbidden("User account is inactive"));
    }
    let principal = user.principal(claims.impersonator());
    let auth = auth_response(&state, &principal, must_change(&state, &principal)).await?;
    Ok(respond(&state, auth, "Token refreshed successfully"))
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Reply<()>> {
    if let Some(claims) =
        refresh_token_from(&headers, &body).and_then(|t| state.jwt.parse_refresh(&t))
        && let (Some(jti), Some(user_id)) = (claims.jti.as_deref(), claims.user_id())
    {
        state
            .refresh_store
            .revoke(jti, user_id)
            .await
            .map_err(|e| AppError::internal(format!("Redis unavailable: {e}")))?;
    }
    Ok(Reply::done("Logged out").with_cookie(state.cookies.clear()))
}

async fn change_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Option<Principal>,
    ValidJson(req): ValidJson<ChangePasswordRequest>,
) -> AppResult<Reply<AuthResponse>> {
    let principal = principal.ok_or_else(AppError::bad_credentials)?;
    if state.config.demo_mode {
        return Err(AppError::forbidden(
            "Ganti password dinonaktifkan pada mode demo",
        ));
    }
    if principal.impersonator_admin_id.is_some() {
        return Err(AppError::forbidden(
            "Tidak dapat mengganti password saat impersonasi",
        ));
    }
    let user = UserRecord::find_by_id(&state.db, principal.id)
        .await?
        .ok_or_else(AppError::bad_credentials)?;
    let current = req.current_password.unwrap_or_default();
    let new = req.new_password.unwrap_or_default();
    let hash = user.password.clone();
    let candidate = current.clone();
    let matches = tokio::task::spawn_blocking(move || verify_password(&candidate, &hash))
        .await
        .unwrap_or(false);
    if !matches {
        return Err(AppError::bad_request("Password saat ini salah"));
    }
    if new == current {
        return Err(AppError::bad_request(
            "Password baru harus berbeda dari password lama",
        ));
    }
    if FORBIDDEN_PASSWORDS.contains(&new.as_str()) {
        return Err(AppError::bad_request(
            "Password tersebut terlalu umum, silakan pilih password lain",
        ));
    }
    let new_for_hash = new.clone();
    let hashed = tokio::task::spawn_blocking(move || hash_password(&new_for_hash))
        .await
        .map_err(|e| AppError::internal(e.to_string()))??;
    sqlx::query("UPDATE users SET password = $1, must_change_password = FALSE, updated_at = $2 WHERE id = $3")
        .bind(&hashed)
        .bind(crate::common::time::now())
        .bind(user.id)
        .execute(&state.db)
        .await?;
    // Every existing session (other devices, possibly stolen refresh tokens) ends here.
    state
        .refresh_store
        .revoke_all(user.id)
        .await
        .map_err(|e| AppError::internal(format!("Redis unavailable: {e}")))?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "auth.password.changed",
        Some(("user", user.id)),
        json!({}),
    )
    .await;
    let mut updated = user.principal(None);
    updated.must_change_password = false;
    let auth = auth_response(&state, &updated, false).await?;
    Ok(respond(&state, auth, "Password changed successfully"))
}

async fn register(
    State(state): State<AppState>,
    ValidJson(req): ValidJson<RegisterRequest>,
) -> AppResult<Reply<AuthResponse>> {
    if !state.config.registration_enabled {
        return Err(AppError::forbidden("Self-registration is disabled"));
    }
    let email = req.email.unwrap_or_default();
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE email = $1)")
        .bind(&email)
        .fetch_one(&state.db)
        .await?;
    if exists {
        return Err(AppError::bad_request(format!(
            "Email already registered: {email}"
        )));
    }
    let role = role_id(&state.db, ROLE_STUDENT)
        .await?
        .ok_or_else(|| AppError::conflict("Default role ROLE_STUDENT not found in database"))?;
    let raw = req.password.unwrap_or_default();
    let hashed = tokio::task::spawn_blocking(move || hash_password(&raw))
        .await
        .map_err(|e| AppError::internal(e.to_string()))??;
    let now = crate::common::time::now();
    let mut tx = state.db.begin().await?;
    let user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, email, password, phone, is_active, must_change_password, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, TRUE, FALSE, $5, $5) RETURNING id",
    )
    .bind(req.name.unwrap_or_default())
    .bind(&email)
    .bind(&hashed)
    .bind(req.phone)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2)")
        .bind(user_id)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let user = UserRecord::find_by_id(&state.db, user_id)
        .await?
        .ok_or_else(|| AppError::internal("user vanished"))?;
    let principal = user.principal(None);
    let mut auth = auth_response(&state, &principal, false).await?;
    auth.roles = vec![ROLE_STUDENT.to_string()];
    Ok(respond(&state, auth, "Registration successful"))
}

async fn me(
    State(state): State<AppState>,
    principal: Principal,
) -> AppResult<Reply<UserProfileResponse>> {
    let user = UserRecord::find_by_id(&state.db, principal.id)
        .await?
        .ok_or_else(|| {
            AppError::bad_request(format!("User not found with id: {}", principal.id))
        })?;
    let teacher_id = crate::common::lookup::teacher_id_for_user(&state.db, user.id).await?;
    let student = crate::common::lookup::student_for_user(&state.db, user.id).await?;
    let impersonated = principal.impersonator_admin_id.is_some();
    let profile = UserProfileResponse {
        id: user.id,
        name: user.name.clone(),
        email: user.email.clone(),
        phone: user.phone.clone(),
        roles: user.roles.clone(),
        teacher_id,
        student_id: student.as_ref().map(|s| s.id),
        classroom_id: student.as_ref().and_then(|s| s.classroom_id),
        classroom_name: student.as_ref().and_then(|s| s.classroom_name.clone()),
        impersonated,
        must_change_password: !state.config.demo_mode && user.must_change_password && !impersonated,
    };
    Ok(Reply::ok(profile, "Success"))
}

async fn impersonate(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    Path(user_id): Path<i64>,
) -> AppResult<Reply<AuthResponse>> {
    principal.require(&[Role::Admin])?;
    let target = UserRecord::find_by_id(&state.db, user_id)
        .await?
        .ok_or_else(|| {
            AppError::bad_request(format!("Target user not found with id: {user_id}"))
        })?;
    if target.roles.iter().any(|r| r == ROLE_ADMIN) || target.id == principal.id {
        return Err(AppError::forbidden(
            "Cannot impersonate another admin or yourself",
        ));
    }
    let target_principal = target.principal(Some(principal.id));
    let auth = auth_response(&state, &target_principal, false).await?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "impersonation.started",
        Some(("user", target.id)),
        json!({ "targetEmail": target.email }),
    )
    .await;
    Ok(respond(&state, auth, "Impersonation started successfully"))
}

async fn stop_impersonate(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
) -> AppResult<Reply<AuthResponse>> {
    let admin_id = principal.impersonator_admin_id.ok_or_else(|| {
        AppError::bad_request("You are not currently in an impersonation session")
    })?;
    let admin = UserRecord::find_by_id(&state.db, admin_id)
        .await?
        .ok_or_else(|| {
            AppError::bad_request(format!("Admin user not found with id: {admin_id}"))
        })?;
    if !(admin.is_active && admin.roles.iter().any(|r| r == ROLE_ADMIN)) {
        return Err(AppError::forbidden(
            "Original administrator account is no longer active",
        ));
    }
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "impersonation.stopped",
        Some(("user", principal.id)),
        json!({}),
    )
    .await;
    let admin_principal = admin.principal(None);
    let auth = auth_response(
        &state,
        &admin_principal,
        must_change(&state, &admin_principal),
    )
    .await?;
    Ok(respond(&state, auth, "Returned to admin session"))
}
