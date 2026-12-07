//! `GET /api/v1/files/**`: downloads with per-file authorization. Files the caller may not read
//! answer 404, so their existence stays hidden.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::common::error::{AppError, AppResult};
use crate::common::lookup::student_for_user;
use crate::modules::materials::FILES_URL_PREFIX;
use crate::security::principal::Principal;
use crate::state::AppState;

const SAFE_INLINE: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/webp",
    "image/gif",
    "application/pdf",
    "audio/mpeg",
    "audio/wav",
    "audio/ogg",
    "video/mp4",
    "video/webm",
];

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/files/{*path}", get(download))
}

pub async fn can_read(state: &AppState, path: &str, principal: &Principal) -> AppResult<bool> {
    if path.trim().is_empty() {
        return Ok(false);
    }
    let is_admin = principal.is_admin();
    let is_teacher = principal.is_teacher();
    if path.starts_with("submissions/") {
        let owner: Option<(i64, i64)> = sqlx::query_as(
            "SELECT su.id, tu.id FROM assignment_submissions sub \
             JOIN students s ON s.id = sub.student_id JOIN users su ON su.id = s.user_id \
             JOIN assignments a ON a.id = sub.assignment_id JOIN teachers t ON t.id = a.teacher_id JOIN users tu ON tu.id = t.user_id \
             WHERE sub.file_path = $1 ORDER BY sub.id LIMIT 1",
        )
        .bind(path)
        .fetch_optional(&state.db)
        .await?;
        let Some((student_user, teacher_user)) = owner else {
            return Ok(false);
        };
        return Ok(is_admin
            || student_user == principal.id
            || (is_teacher && teacher_user == principal.id));
    }
    if path.starts_with("materials/") {
        let materials: Vec<(bool, Option<i64>)> = sqlx::query_as(
            "SELECT is_published, classroom_id FROM learning_materials WHERE file_path = $1 OR file_url = $2",
        )
        .bind(path)
        .bind(format!("{FILES_URL_PREFIX}{path}"))
        .fetch_all(&state.db)
        .await?;
        if materials.is_empty() {
            return Ok(false);
        }
        if is_admin || is_teacher {
            return Ok(true);
        }
        let Some(student) = student_for_user(&state.db, principal.id).await? else {
            return Ok(false);
        };
        return Ok(materials.iter().any(|(published, classroom)| {
            *published && (classroom.is_none() || *classroom == student.classroom_id)
        }));
    }
    Ok(is_admin || is_teacher)
}

async fn download(
    State(state): State<AppState>,
    principal: Principal,
    Path(path): Path<String>,
) -> AppResult<Response> {
    let lower = path.to_lowercase();
    if lower.ends_with(".html")
        || lower.ends_with(".htm")
        || lower.ends_with(".svg")
        || lower.ends_with(".jsp")
    {
        return Err(AppError::Empty(StatusCode::FORBIDDEN));
    }
    if !can_read(&state, &path, &principal).await? {
        return Err(AppError::Empty(StatusCode::NOT_FOUND));
    }
    let bytes = state.storage.load(&path).await?;
    let mut content_type = mime_guess::from_path(&path)
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_string();
    if content_type.contains("html")
        || content_type.contains("svg")
        || content_type.contains("javascript")
    {
        content_type = "application/octet-stream".into();
    }
    let disposition = if SAFE_INLINE.contains(&content_type.as_str()) {
        "inline"
    } else {
        "attachment"
    };
    let file_name = path.rsplit('/').next().unwrap_or(&path).replace('"', "");
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("{disposition}; filename=\"{file_name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}
