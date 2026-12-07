//! Announcements for everyone, teachers or students.

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, put};
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::common::de;
use crate::common::error::{AppError, AppResult};
use crate::common::response::Reply;
use crate::common::time::now;
use crate::common::validation::{ValidJson, Validate, Validator};
use crate::security::principal::{Principal, Role};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/announcements", get(list).post(create))
        .route("/api/v1/announcements/{id}", put(update).delete(delete))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementDto {
    title: Option<String>,
    content: Option<String>,
    #[serde(default = "default_target")]
    target: Option<String>,
    #[serde(default = "default_published", deserialize_with = "de::opt_bool")]
    published: Option<bool>,
}

fn default_target() -> Option<String> {
    Some("all".into())
}

fn default_published() -> Option<bool> {
    Some(true)
}

impl Validate for AnnouncementDto {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("title", &self.title, "Title is required");
        v.not_blank("content", &self.content, "Content is required");
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementResponse {
    id: i64,
    title: String,
    content: String,
    target: String,
    published: bool,
    created_at: NaiveDateTime,
}

const SELECT: &str =
    "SELECT id, title, content, target, is_published AS published, created_at FROM announcements";

async fn find(state: &AppState, id: i64) -> AppResult<AnnouncementResponse> {
    sqlx::query_as::<_, AnnouncementResponse>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::bad_request(format!("Announcement not found: {id}")))
}

async fn list(
    State(state): State<AppState>,
    principal: Principal,
) -> AppResult<Reply<Vec<AnnouncementResponse>>> {
    let rows = if principal.is_admin() {
        sqlx::query_as::<_, AnnouncementResponse>(sqlx::AssertSqlSafe(format!(
            "{SELECT} ORDER BY created_at DESC, id DESC"
        )))
        .fetch_all(&state.db)
        .await?
    } else {
        let targets: Vec<&str> = if principal.is_teacher() {
            vec!["all", "teacher"]
        } else {
            vec!["all", "student"]
        };
        sqlx::query_as::<_, AnnouncementResponse>(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE is_published = TRUE AND target = ANY($1) ORDER BY created_at DESC, id DESC"
        )))
        .bind(targets)
        .fetch_all(&state.db)
        .await?
    };
    Ok(Reply::ok(rows, "Announcements fetched"))
}

async fn create(
    State(state): State<AppState>,
    principal: Principal,
    ValidJson(dto): ValidJson<AnnouncementDto>,
) -> AppResult<Reply<AnnouncementResponse>> {
    principal.require(&[Role::Admin])?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO announcements (title, content, target, is_published, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5) RETURNING id",
    )
    .bind(&dto.title)
    .bind(&dto.content)
    .bind(dto.target.clone().unwrap_or_else(|| "all".into()))
    .bind(dto.published.unwrap_or(false))
    .bind(now())
    .fetch_one(&state.db)
    .await?;
    Ok(Reply::created(
        find(&state, id).await?,
        "Announcement created",
    ))
}

async fn update(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<AnnouncementDto>,
) -> AppResult<Reply<AnnouncementResponse>> {
    principal.require(&[Role::Admin])?;
    find(&state, id).await?;
    sqlx::query("UPDATE announcements SET title = $1, content = $2, target = $3, is_published = $4, updated_at = $5 WHERE id = $6")
        .bind(&dto.title)
        .bind(&dto.content)
        .bind(dto.target.clone().unwrap_or_else(|| "all".into()))
        .bind(dto.published.unwrap_or(false))
        .bind(now())
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Reply::ok(find(&state, id).await?, "Announcement updated"))
}

async fn delete(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin])?;
    let deleted = sqlx::query("DELETE FROM announcements WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::bad_request(format!(
            "Announcement not found: {id}"
        )));
    }
    Ok(Reply::done("Announcement deleted"))
}
