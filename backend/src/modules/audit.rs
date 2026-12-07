//! Audit trail: who did what, from where, and on whose behalf.
//!
//! Entries are written after the action succeeded (or, for sign-in failures, after it was refused).
//! Writing is best effort: a failed insert is logged as an error but never turns a successful
//! request into a failed one. Only admins can read the trail, and nothing can change or delete it.

use axum::Router;
use axum::extract::{Query, State};
use axum::routing::get;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use crate::common::error::AppResult;
use crate::common::response::Reply;
use crate::security::principal::{Principal, Role};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/admin/audit-logs", get(list))
}

/// Who performed an action. Built from the signed-in principal, or from a bare e-mail for
/// anonymous events such as a failed sign-in.
#[derive(Clone, Debug)]
pub struct Actor {
    pub user_id: Option<i64>,
    pub email: String,
    pub impersonator_id: Option<i64>,
    pub ip: String,
}

impl Actor {
    pub fn of(principal: &Principal, ip: &str) -> Actor {
        Actor {
            user_id: Some(principal.id),
            email: principal.email.clone(),
            impersonator_id: principal.impersonator_admin_id,
            ip: ip.to_string(),
        }
    }

    pub fn anonymous(email: &str, ip: &str) -> Actor {
        Actor {
            user_id: None,
            email: email.trim().chars().take(255).collect(),
            impersonator_id: None,
            ip: ip.to_string(),
        }
    }
}

/// What an action was applied to, e.g. `("user", 42)`.
pub type Target<'a> = Option<(&'a str, i64)>;

/// Records one entry. Never fails the caller.
pub async fn record(db: &PgPool, actor: &Actor, action: &str, target: Target<'_>, details: Value) {
    let result = sqlx::query(
        "INSERT INTO audit_logs (actor_user_id, actor_email, impersonator_user_id, action, target_type, target_id, details, ip_address, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(actor.user_id)
    .bind(&actor.email)
    .bind(actor.impersonator_id)
    .bind(action)
    .bind(target.map(|(kind, _)| kind))
    .bind(target.map(|(_, id)| id))
    .bind(&details)
    .bind((!actor.ip.is_empty()).then_some(actor.ip.as_str()))
    // Same local wall-clock time as every other timestamp in the app (TZ of the backend).
    .bind(crate::common::time::now())
    .execute(db)
    .await;
    if let Err(e) = result {
        tracing::error!(
            "Could not write audit log entry {action} for {}: {e}",
            actor.email
        );
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogResponse {
    id: i64,
    actor_user_id: Option<i64>,
    actor_email: String,
    impersonator_user_id: Option<i64>,
    impersonator_email: Option<String>,
    action: String,
    target_type: Option<String>,
    target_id: Option<i64>,
    details: Value,
    ip_address: Option<String>,
    created_at: NaiveDateTime,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuditFilter {
    action: Option<String>,
    actor_id: Option<i64>,
    /// Keyset pagination: only entries with a smaller id (older) than this.
    before: Option<i64>,
    limit: Option<i64>,
}

async fn list(
    State(state): State<AppState>,
    principal: Principal,
    Query(filter): Query<AuditFilter>,
) -> AppResult<Reply<Vec<AuditLogResponse>>> {
    principal.require(&[Role::Admin])?;
    let limit = filter.limit.unwrap_or(50).clamp(1, 200);
    // `action` matches a prefix, so "auth.login" finds both successful and failed sign-ins.
    let action = filter
        .action
        .filter(|a| !a.trim().is_empty())
        .map(|a| format!("{}%", a.trim().replace(['%', '_'], "")));
    let rows = sqlx::query_as::<_, AuditLogResponse>(
        "SELECT a.id, a.actor_user_id, a.actor_email, a.impersonator_user_id, i.email AS impersonator_email, \
         a.action, a.target_type, a.target_id, a.details, a.ip_address, a.created_at \
         FROM audit_logs a LEFT JOIN users i ON i.id = a.impersonator_user_id \
         WHERE ($1::text IS NULL OR a.action LIKE $1) \
           AND ($2::bigint IS NULL OR a.actor_user_id = $2 OR a.impersonator_user_id = $2) \
           AND ($3::bigint IS NULL OR a.id < $3) \
         ORDER BY a.id DESC LIMIT $4",
    )
    .bind(action)
    .bind(filter.actor_id)
    .bind(filter.before)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Audit logs fetched successfully"))
}
