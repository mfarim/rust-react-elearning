//! Learning materials with optional file uploads and view tracking.

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::common::de;
use crate::common::error::{AppError, AppResult};
use crate::common::lookup::{student_for_user, teacher_id_for_user};
use crate::common::multipart::Form;
use crate::common::response::Reply;
use crate::common::time::now;
use crate::common::validation::{Validate, Validator, validate};
use crate::security::principal::{Principal, Role};
use crate::state::AppState;

pub const FILES_URL_PREFIX: &str = "/api/v1/files/";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/materials", get(list).post(create))
        .route(
            "/api/v1/materials/{id}",
            get(get_one).put(update).delete(delete),
        )
        .route("/api/v1/materials/{id}/views", post(record_view))
        .route("/api/v1/materials/{id}/viewers", get(viewers))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialDto {
    #[serde(default, deserialize_with = "de::opt_i64")]
    subject_id: Option<i64>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    classroom_id: Option<i64>,
    title: Option<String>,
    description: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    content: Option<String>,
    file_url: Option<String>,
    #[serde(default, deserialize_with = "de::opt_bool")]
    published: Option<bool>,
}

impl Validate for MaterialDto {
    fn validate(&self, v: &mut Validator) {
        v.not_null("subjectId", &self.subject_id, "Subject ID is required");
        v.not_blank("title", &self.title, "Title is required");
        v.not_blank(
            "type",
            &self.kind,
            "Type is required (e.g. PDF, VIDEO, ARTICLE)",
        );
    }
}

/// The JSON `data` part of the multipart request, validated.
fn read_dto(form: &Form) -> AppResult<MaterialDto> {
    let raw = form
        .text("data")
        .ok_or_else(|| AppError::bad_request("Required part 'data' is not present."))?;
    let dto: MaterialDto = serde_json::from_str(&raw)
        .map_err(|e| AppError::bad_request(format!("Malformed request body: {e}")))?;
    validate(&dto)?;
    Ok(dto)
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct MaterialResponse {
    id: i64,
    teacher_id: i64,
    teacher_name: String,
    subject_id: i64,
    subject_name: String,
    classroom_id: Option<i64>,
    classroom_name: String,
    title: String,
    description: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    content: Option<String>,
    file_url: Option<String>,
    file_path: Option<String>,
    published: bool,
    total_views: i64,
    has_viewed: bool,
    created_at: NaiveDateTime,
    #[serde(skip)]
    teacher_user_id: i64,
}

/// `$1` is the student id used for `hasViewed` (NULL for staff).
const SELECT: &str = "SELECT m.id, m.teacher_id, tu.name AS teacher_name, m.subject_id, s.name AS subject_name, \
    m.classroom_id, COALESCE(c.name, 'All Classes') AS classroom_name, m.title, m.description, m.type AS kind, \
    m.content, m.file_url, m.file_path, m.is_published AS published, \
    (SELECT COUNT(*) FROM material_views v WHERE v.learning_material_id = m.id) AS total_views, \
    ($1::bigint IS NOT NULL AND EXISTS (SELECT 1 FROM material_views v WHERE v.learning_material_id = m.id AND v.student_id = $1)) AS has_viewed, \
    m.created_at, t.user_id AS teacher_user_id \
    FROM learning_materials m JOIN teachers t ON t.id = m.teacher_id JOIN users tu ON tu.id = t.user_id \
    JOIN subjects s ON s.id = m.subject_id LEFT JOIN classrooms c ON c.id = m.classroom_id";

async fn find(
    state: &AppState,
    id: i64,
    student_id: Option<i64>,
) -> AppResult<Option<MaterialResponse>> {
    Ok(
        sqlx::query_as::<_, MaterialResponse>(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE m.id = $2"
        )))
        .bind(student_id)
        .bind(id)
        .fetch_optional(&state.db)
        .await?,
    )
}

async fn list(
    State(state): State<AppState>,
    principal: Principal,
) -> AppResult<Reply<Vec<MaterialResponse>>> {
    let rows = if principal.is_admin() {
        sqlx::query_as::<_, MaterialResponse>(sqlx::AssertSqlSafe(format!(
            "{SELECT} ORDER BY m.id"
        )))
        .bind(None::<i64>)
        .fetch_all(&state.db)
        .await?
    } else if principal.is_teacher() {
        let teacher_id = teacher_id_for_user(&state.db, principal.id)
            .await?
            .ok_or_else(|| AppError::bad_request("Teacher profile not found"))?;
        sqlx::query_as::<_, MaterialResponse>(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE m.teacher_id = $2 ORDER BY m.id"
        )))
        .bind(None::<i64>)
        .bind(teacher_id)
        .fetch_all(&state.db)
        .await?
    } else {
        let student = student_for_user(&state.db, principal.id)
            .await?
            .ok_or_else(|| AppError::bad_request("Student profile not found"))?;
        match student.classroom_id {
            None => Vec::new(),
            Some(classroom_id) => {
                sqlx::query_as::<_, MaterialResponse>(sqlx::AssertSqlSafe(format!(
                    "{SELECT} WHERE m.is_published = TRUE AND m.classroom_id = $2 ORDER BY m.id"
                )))
                .bind(Some(student.id))
                .bind(classroom_id)
                .fetch_all(&state.db)
                .await?
            }
        }
    };
    Ok(Reply::ok(rows, "Materials fetched successfully"))
}

async fn get_one(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<MaterialResponse>> {
    let staff = principal.is_admin() || principal.is_teacher();
    let material = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Material not found with id: {id}")))?;
    if staff {
        return Ok(Reply::ok(material, "Material details"));
    }
    let student = student_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| AppError::bad_request("Student profile not found"))?;
    if !material.published {
        return Err(AppError::forbidden("Material is not published"));
    }
    if let Some(cid) = material.classroom_id
        && student.classroom_id != Some(cid)
    {
        return Err(AppError::forbidden(
            "You are not authorized to view this material",
        ));
    }
    let material = find(&state, id, Some(student.id))
        .await?
        .ok_or_else(|| AppError::internal("material vanished"))?;
    Ok(Reply::ok(material, "Material details"))
}

/// Only http(s) links of at most 2048 characters; an unchanged link is kept as it is.
fn validate_external_url(url: Option<&str>, current: Option<&str>) -> AppResult<Option<String>> {
    let Some(url) = url.filter(|u| !u.trim().is_empty()) else {
        return Ok(None);
    };
    let trimmed = url.trim();
    if Some(trimmed) == current {
        return Ok(current.map(str::to_string));
    }
    let lower = trimmed.to_lowercase();
    if (lower.starts_with("https://") || lower.starts_with("http://"))
        && trimmed.chars().count() <= 2048
    {
        return Ok(Some(trimmed.to_string()));
    }
    Err(AppError::bad_request(
        "Tautan lampiran harus berupa URL http:// atau https:// yang valid",
    ))
}

async fn check_subject_and_classroom(state: &AppState, dto: &MaterialDto) -> AppResult<()> {
    let subject_id = dto.subject_id.unwrap_or_default();
    let subject: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM subjects WHERE id = $1)")
        .bind(subject_id)
        .fetch_one(&state.db)
        .await?;
    if !subject {
        return Err(AppError::bad_request(format!(
            "Subject not found: {subject_id}"
        )));
    }
    if let Some(cid) = dto.classroom_id {
        let classroom: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM classrooms WHERE id = $1)")
                .bind(cid)
                .fetch_one(&state.db)
                .await?;
        if !classroom {
            return Err(AppError::bad_request(format!("Classroom not found: {cid}")));
        }
    }
    Ok(())
}

async fn create(
    State(state): State<AppState>,
    principal: Principal,
    form: Form,
) -> AppResult<Reply<MaterialResponse>> {
    let dto = read_dto(&form)?;
    principal.require(&[Role::Admin, Role::Teacher])?;
    let teacher_id = teacher_id_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| {
            AppError::bad_request(format!(
                "Teacher profile not found for user: {}",
                principal.email
            ))
        })?;
    check_subject_and_classroom(&state, &dto).await?;
    let mut file_url = validate_external_url(dto.file_url.as_deref(), None)?;
    let mut file_path = None;
    if let Some(file) = form.file("file").filter(|f| !f.is_empty()) {
        let key = state.storage.store_file(file, "materials").await?;
        file_url = Some(format!("{FILES_URL_PREFIX}{key}"));
        file_path = Some(key);
    }
    let id: Result<i64, sqlx::Error> = sqlx::query_scalar(
        "INSERT INTO learning_materials (teacher_id, subject_id, classroom_id, title, description, type, content, \
         file_url, file_path, is_published, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11) RETURNING id",
    )
    .bind(teacher_id)
    .bind(dto.subject_id)
    .bind(dto.classroom_id)
    .bind(&dto.title)
    .bind(&dto.description)
    .bind(&dto.kind)
    .bind(&dto.content)
    .bind(&file_url)
    .bind(&file_path)
    .bind(dto.published.unwrap_or(false))
    .bind(now())
    .fetch_one(&state.db)
    .await;
    let id = match id {
        Ok(id) => id,
        Err(e) => {
            state.storage.delete(file_path.as_deref()).await;
            return Err(e.into());
        }
    };
    let material = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::internal("material vanished"))?;
    Ok(Reply::created(material, "Material created successfully"))
}

async fn owned_material(
    state: &AppState,
    principal: &Principal,
    id: i64,
    action: &str,
) -> AppResult<MaterialResponse> {
    let material = find(state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Material not found: {id}")))?;
    if !principal.is_admin() && material.teacher_user_id != principal.id {
        return Err(AppError::forbidden(format!(
            "You are not allowed to {action} this material"
        )));
    }
    Ok(material)
}

async fn update(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    form: Form,
) -> AppResult<Reply<MaterialResponse>> {
    let dto = read_dto(&form)?;
    principal.require(&[Role::Admin, Role::Teacher])?;
    let material = owned_material(&state, &principal, id, "update").await?;
    check_subject_and_classroom(&state, &dto).await?;
    let mut file_url = material.file_url.clone();
    let mut file_path = material.file_path.clone();
    if let Some(file) = form.file("file").filter(|f| !f.is_empty()) {
        state.storage.delete(material.file_path.as_deref()).await;
        let key = state.storage.store_file(file, "materials").await?;
        file_url = Some(format!("{FILES_URL_PREFIX}{key}"));
        file_path = Some(key);
    } else if dto.file_url.is_some() {
        file_url = validate_external_url(dto.file_url.as_deref(), material.file_url.as_deref())?;
    }
    sqlx::query(
        "UPDATE learning_materials SET subject_id = $1, classroom_id = $2, title = $3, description = $4, type = $5, \
         content = $6, file_url = $7, file_path = $8, is_published = $9, updated_at = $10 WHERE id = $11",
    )
    .bind(dto.subject_id)
    .bind(dto.classroom_id)
    .bind(&dto.title)
    .bind(&dto.description)
    .bind(&dto.kind)
    .bind(&dto.content)
    .bind(&file_url)
    .bind(&file_path)
    .bind(dto.published.unwrap_or(false))
    .bind(now())
    .bind(id)
    .execute(&state.db)
    .await?;
    let material = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::internal("material vanished"))?;
    Ok(Reply::ok(material, "Material updated successfully"))
}

async fn delete(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    let material = owned_material(&state, &principal, id, "delete").await?;
    sqlx::query("DELETE FROM learning_materials WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    state.storage.delete(material.file_path.as_deref()).await;
    Ok(Reply::done("Material deleted successfully"))
}

async fn record_view(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Student])?;
    let student = student_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| AppError::bad_request("Student profile not found"))?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM learning_materials WHERE id = $1)")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    if !exists {
        return Err(AppError::bad_request("Material not found"));
    }
    sqlx::query(
        "INSERT INTO material_views (learning_material_id, student_id, viewed_at) VALUES ($1, $2, $3) \
         ON CONFLICT (learning_material_id, student_id) DO NOTHING",
    )
    .bind(id)
    .bind(student.id)
    .bind(now())
    .execute(&state.db)
    .await?;
    Ok(Reply::done("View recorded"))
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct ViewerResponse {
    student_id: i64,
    student_name: String,
    nis: String,
    viewed_at: NaiveDateTime,
}

async fn viewers(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<Vec<ViewerResponse>>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    let material = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request("Material not found"))?;
    if !principal.is_admin() && material.teacher_user_id != principal.id {
        return Err(AppError::forbidden(
            "You are not allowed to view analytics for this material",
        ));
    }
    let rows = sqlx::query_as::<_, ViewerResponse>(
        "SELECT v.student_id, u.name AS student_name, s.nis, v.viewed_at FROM material_views v \
         JOIN students s ON s.id = v.student_id JOIN users u ON u.id = s.user_id \
         WHERE v.learning_material_id = $1 ORDER BY v.id",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Viewers fetched successfully"))
}
