//! Classrooms and subjects.

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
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
        .route(
            "/api/v1/classrooms",
            get(list_classrooms).post(create_classroom),
        )
        .route(
            "/api/v1/classrooms/{id}",
            get(get_classroom)
                .put(update_classroom)
                .delete(delete_classroom),
        )
        .route("/api/v1/subjects", get(list_subjects).post(create_subject))
        .route(
            "/api/v1/subjects/{id}",
            get(get_subject).put(update_subject).delete(delete_subject),
        )
}

async fn teacher_exists(state: &AppState, id: i64) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM teachers WHERE id = $1)")
            .bind(id)
            .fetch_one(&state.db)
            .await?,
    )
}

// ---------------------------------------------------------------------------------------------
// Classrooms
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassroomDto {
    name: Option<String>,
    #[serde(default, deserialize_with = "de::opt_i32")]
    level: Option<i32>,
    #[serde(default, deserialize_with = "de::opt_i32")]
    capacity: Option<i32>,
    #[serde(default, deserialize_with = "de::opt_string")]
    academic_year: Option<String>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    homeroom_teacher_id: Option<i64>,
}

impl Validate for ClassroomDto {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("name", &self.name, "Classroom name is required");
        v.not_null("level", &self.level, "Level is required");
        v.not_blank(
            "academicYear",
            &self.academic_year,
            "Academic year is required",
        );
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ClassroomResponse {
    id: i64,
    name: String,
    level: i32,
    capacity: i32,
    academic_year: String,
    homeroom_teacher_id: Option<i64>,
    homeroom_teacher_name: Option<String>,
    created_at: NaiveDateTime,
}

const CLASSROOM_SELECT: &str = "SELECT c.id, c.name, c.level, c.capacity, c.academic_year, c.homeroom_teacher_id, \
    u.name AS homeroom_teacher_name, c.created_at FROM classrooms c \
    LEFT JOIN teachers t ON t.id = c.homeroom_teacher_id LEFT JOIN users u ON u.id = t.user_id";

async fn find_classroom(state: &AppState, id: i64) -> AppResult<ClassroomResponse> {
    sqlx::query_as::<_, ClassroomResponse>(sqlx::AssertSqlSafe(format!(
        "{CLASSROOM_SELECT} WHERE c.id = $1"
    )))
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::bad_request(format!("Classroom not found with id: {id}")))
}

async fn list_classrooms(
    State(state): State<AppState>,
) -> AppResult<Reply<Vec<ClassroomResponse>>> {
    let rows = sqlx::query_as::<_, ClassroomResponse>(sqlx::AssertSqlSafe(format!(
        "{CLASSROOM_SELECT} ORDER BY c.id"
    )))
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Classrooms fetched successfully"))
}

async fn get_classroom(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> AppResult<Reply<ClassroomResponse>> {
    Ok(Reply::ok(
        find_classroom(&state, id).await?,
        "Classroom details",
    ))
}

async fn create_classroom(
    State(state): State<AppState>,
    principal: Principal,
    ValidJson(dto): ValidJson<ClassroomDto>,
) -> AppResult<Reply<ClassroomResponse>> {
    principal.require(&[Role::Admin])?;
    if let Some(tid) = dto.homeroom_teacher_id
        && !teacher_exists(&state, tid).await?
    {
        return Err(AppError::bad_request("Homeroom teacher not found"));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO classrooms (name, level, capacity, academic_year, homeroom_teacher_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING id",
    )
    .bind(&dto.name)
    .bind(dto.level)
    .bind(dto.capacity.unwrap_or(30))
    .bind(&dto.academic_year)
    .bind(dto.homeroom_teacher_id)
    .bind(now())
    .fetch_one(&state.db)
    .await?;
    Ok(Reply::created(
        find_classroom(&state, id).await?,
        "Classroom created successfully",
    ))
}

async fn update_classroom(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<ClassroomDto>,
) -> AppResult<Reply<ClassroomResponse>> {
    principal.require(&[Role::Admin])?;
    find_classroom(&state, id).await?;
    if let Some(tid) = dto.homeroom_teacher_id
        && !teacher_exists(&state, tid).await?
    {
        return Err(AppError::bad_request("Homeroom teacher not found"));
    }
    sqlx::query(
        "UPDATE classrooms SET name = $1, level = $2, capacity = COALESCE($3, capacity), academic_year = $4, \
         homeroom_teacher_id = $5, updated_at = $6 WHERE id = $7",
    )
    .bind(&dto.name)
    .bind(dto.level)
    .bind(dto.capacity)
    .bind(&dto.academic_year)
    .bind(dto.homeroom_teacher_id)
    .bind(now())
    .bind(id)
    .execute(&state.db)
    .await?;
    Ok(Reply::ok(
        find_classroom(&state, id).await?,
        "Classroom updated successfully",
    ))
}

async fn delete_classroom(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin])?;
    let deleted = sqlx::query("DELETE FROM classrooms WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::bad_request(format!(
            "Classroom not found with id: {id}"
        )));
    }
    Ok(Reply::done("Classroom deleted successfully"))
}

// ---------------------------------------------------------------------------------------------
// Subjects
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectDto {
    name: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    code: Option<String>,
    description: Option<String>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    teacher_id: Option<i64>,
    #[serde(default = "default_credits", deserialize_with = "de::opt_i32")]
    credits: Option<i32>,
}

fn default_credits() -> Option<i32> {
    Some(2)
}

impl Validate for SubjectDto {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("name", &self.name, "Subject name is required");
        v.not_blank("code", &self.code, "Subject code is required");
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SubjectResponse {
    id: i64,
    name: String,
    code: String,
    description: Option<String>,
    teacher_id: Option<i64>,
    teacher_name: Option<String>,
    credits: i32,
    created_at: NaiveDateTime,
}

const SUBJECT_SELECT: &str = "SELECT s.id, s.name, s.code, s.description, s.teacher_id, u.name AS teacher_name, \
    s.credits, s.created_at FROM subjects s LEFT JOIN teachers t ON t.id = s.teacher_id LEFT JOIN users u ON u.id = t.user_id";

async fn find_subject(state: &AppState, id: i64) -> AppResult<SubjectResponse> {
    sqlx::query_as::<_, SubjectResponse>(sqlx::AssertSqlSafe(format!(
        "{SUBJECT_SELECT} WHERE s.id = $1"
    )))
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::bad_request(format!("Subject not found with id: {id}")))
}

async fn code_taken(state: &AppState, code: &str) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM subjects WHERE code = $1)")
            .bind(code)
            .fetch_one(&state.db)
            .await?,
    )
}

async fn list_subjects(State(state): State<AppState>) -> AppResult<Reply<Vec<SubjectResponse>>> {
    let rows = sqlx::query_as::<_, SubjectResponse>(sqlx::AssertSqlSafe(format!(
        "{SUBJECT_SELECT} ORDER BY s.id"
    )))
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Subjects fetched successfully"))
}

async fn get_subject(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> AppResult<Reply<SubjectResponse>> {
    Ok(Reply::ok(
        find_subject(&state, id).await?,
        "Subject details",
    ))
}

async fn create_subject(
    State(state): State<AppState>,
    principal: Principal,
    ValidJson(dto): ValidJson<SubjectDto>,
) -> AppResult<Reply<SubjectResponse>> {
    principal.require(&[Role::Admin])?;
    let code = dto.code.clone().unwrap_or_default();
    if code_taken(&state, &code).await? {
        return Err(AppError::bad_request(format!(
            "Subject code already exists: {code}"
        )));
    }
    if let Some(tid) = dto.teacher_id
        && !teacher_exists(&state, tid).await?
    {
        return Err(AppError::bad_request(format!(
            "Teacher not found with id: {tid}"
        )));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO subjects (name, code, description, teacher_id, credits, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING id",
    )
    .bind(&dto.name)
    .bind(&code)
    .bind(&dto.description)
    .bind(dto.teacher_id)
    .bind(dto.credits.unwrap_or(2))
    .bind(now())
    .fetch_one(&state.db)
    .await?;
    Ok(Reply::created(
        find_subject(&state, id).await?,
        "Subject created successfully",
    ))
}

async fn update_subject(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<SubjectDto>,
) -> AppResult<Reply<SubjectResponse>> {
    principal.require(&[Role::Admin])?;
    let current = find_subject(&state, id).await?;
    let code = dto.code.clone().unwrap_or_default();
    if current.code != code && code_taken(&state, &code).await? {
        return Err(AppError::bad_request(format!(
            "Subject code already in use: {code}"
        )));
    }
    if let Some(tid) = dto.teacher_id
        && !teacher_exists(&state, tid).await?
    {
        return Err(AppError::bad_request(format!(
            "Teacher not found with id: {tid}"
        )));
    }
    sqlx::query(
        "UPDATE subjects SET name = $1, code = $2, description = $3, credits = COALESCE($4, credits), teacher_id = $5, \
         updated_at = $6 WHERE id = $7",
    )
    .bind(&dto.name)
    .bind(&code)
    .bind(&dto.description)
    .bind(dto.credits)
    .bind(dto.teacher_id)
    .bind(now())
    .bind(id)
    .execute(&state.db)
    .await?;
    Ok(Reply::ok(
        find_subject(&state, id).await?,
        "Subject updated successfully",
    ))
}

async fn delete_subject(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin])?;
    let deleted = sqlx::query("DELETE FROM subjects WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::bad_request(format!(
            "Subject not found with id: {id}"
        )));
    }
    Ok(Reply::done("Subject deleted successfully"))
}
