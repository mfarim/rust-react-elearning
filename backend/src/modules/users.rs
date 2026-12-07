//! Teachers and students,
//! including the student Excel import and exam cards.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use chrono::{NaiveDate, NaiveDateTime};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

use crate::common::de;
use crate::common::error::{AppError, AppResult};
use crate::common::excel::Sheet;
use crate::common::lookup::{hash_password, role_id};
use crate::common::multipart::Form;
use crate::common::passwords::generate_temporary_password;
use crate::common::response::Reply;
use crate::common::time::{now, opt_date};
use crate::common::validation::{ValidJson, Validate, Validator, is_blank};
use crate::modules::audit::{self, Actor};
use crate::security::middleware::ClientIp;
use crate::security::principal::{Principal, ROLE_STUDENT, ROLE_TEACHER, Role};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/students", get(list_students).post(create_student))
        .route("/api/v1/students/import-excel", post(import_students))
        .route("/api/v1/students/exam-cards", get(exam_cards))
        .route(
            "/api/v1/students/{id}",
            get(get_student).put(update_student).delete(delete_student),
        )
        .route("/api/v1/teachers", get(list_teachers).post(create_teacher))
        .route(
            "/api/v1/teachers/{id}",
            get(get_teacher).put(update_teacher).delete(delete_teacher),
        )
}

const STAFF: &[Role] = &[Role::Admin, Role::Teacher];

async fn hash(raw: String) -> AppResult<String> {
    tokio::task::spawn_blocking(move || hash_password(&raw))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
        .map_err(AppError::Internal)
}

/// A newly created account. `temporaryPassword` is only present when the admin left the password
/// empty: it is generated once, returned once and never stored in plain text.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Created<T: Serialize> {
    #[serde(flatten)]
    account: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    temporary_password: Option<String>,
}

/// The password the admin typed, or a fresh random one (returned as the second value).
fn initial_password(typed: &Option<String>) -> (String, Option<String>) {
    if is_blank(typed) {
        let generated = generate_temporary_password();
        (generated.clone(), Some(generated))
    } else {
        (typed.clone().unwrap_or_default(), None)
    }
}

async fn email_exists(state: &AppState, email: &str) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE email = $1)")
            .bind(email)
            .fetch_one(&state.db)
            .await?,
    )
}

async fn classroom_exists(state: &AppState, id: i64) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM classrooms WHERE id = $1)")
            .bind(id)
            .fetch_one(&state.db)
            .await?,
    )
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClassroomFilter {
    #[serde(default, deserialize_with = "de::opt_i64")]
    classroom_id: Option<i64>,
}

// ---------------------------------------------------------------------------------------------
// Students
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudentDto {
    name: Option<String>,
    email: Option<String>,
    password: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    phone: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    nis: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    nisn: Option<String>,
    #[serde(default, deserialize_with = "opt_date::deserialize")]
    birth_date: Option<NaiveDate>,
    #[serde(default, deserialize_with = "gender")]
    gender: Option<String>,
    address: Option<String>,
    photo: Option<String>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    classroom_id: Option<i64>,
}

/// `Gender` enum: M, F, L, P (empty means not given).
fn gender<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value: Option<String> = Option::deserialize(d)?;
    match value.as_deref() {
        None | Some("") => Ok(None),
        Some(g @ ("M" | "F" | "L" | "P")) => Ok(Some(g.to_string())),
        Some(other) => Err(serde::de::Error::custom(format!("invalid gender: {other}"))),
    }
}

impl Validate for StudentDto {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("name", &self.name, "Name is required");
        v.email("email", &self.email, "Invalid email format");
        v.not_blank("email", &self.email, "Email is required");
        v.size(
            "password",
            &self.password,
            0,
            72,
            "Password must be at most 72 characters",
        );
        v.not_blank("nis", &self.nis, "NIS is required");
        v.not_null("gender", &self.gender, "Gender is required (M or F)");
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct StudentResponse {
    id: i64,
    user_id: i64,
    name: String,
    email: String,
    phone: Option<String>,
    nis: String,
    nisn: Option<String>,
    birth_date: Option<NaiveDate>,
    gender: String,
    address: Option<String>,
    photo: Option<String>,
    classroom_id: Option<i64>,
    classroom_name: Option<String>,
    active: bool,
    created_at: NaiveDateTime,
}

const STUDENT_SELECT: &str = "SELECT s.id, s.user_id, u.name, u.email, u.phone, s.nis, s.nisn, s.birth_date, s.gender, \
    s.address, s.photo, s.classroom_id, c.name AS classroom_name, u.is_active AS active, s.created_at \
    FROM students s JOIN users u ON u.id = s.user_id LEFT JOIN classrooms c ON c.id = s.classroom_id";

async fn find_student(state: &AppState, id: i64) -> AppResult<StudentResponse> {
    sqlx::query_as::<_, StudentResponse>(sqlx::AssertSqlSafe(format!(
        "{STUDENT_SELECT} WHERE s.id = $1"
    )))
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::bad_request(format!("Student not found with id: {id}")))
}

async fn list_students(
    State(state): State<AppState>,
    principal: Principal,
    Query(filter): Query<ClassroomFilter>,
) -> AppResult<Reply<Vec<StudentResponse>>> {
    principal.require(STAFF)?;
    let rows = sqlx::query_as::<_, StudentResponse>(sqlx::AssertSqlSafe(format!(
        "{STUDENT_SELECT} WHERE ($1::bigint IS NULL OR s.classroom_id = $1) ORDER BY s.id"
    )))
    .bind(filter.classroom_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Students fetched successfully"))
}

async fn get_student(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<StudentResponse>> {
    principal.require(STAFF)?;
    Ok(Reply::ok(
        find_student(&state, id).await?,
        "Student details",
    ))
}

async fn create_student(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    ValidJson(dto): ValidJson<StudentDto>,
) -> AppResult<Reply<Created<StudentResponse>>> {
    principal.require(&[Role::Admin])?;
    let email = dto.email.clone().unwrap_or_default();
    let nis = dto.nis.clone().unwrap_or_default();
    if email_exists(&state, &email).await? {
        return Err(AppError::bad_request(format!(
            "Email is already registered: {email}"
        )));
    }
    let nis_taken: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM students WHERE nis = $1)")
            .bind(&nis)
            .fetch_one(&state.db)
            .await?;
    if nis_taken {
        return Err(AppError::bad_request(format!(
            "NIS is already registered: {nis}"
        )));
    }
    let role = role_id(&state.db, ROLE_STUDENT)
        .await?
        .ok_or_else(|| AppError::conflict("ROLE_STUDENT not found"))?;
    let (raw, temporary_password) = initial_password(&dto.password);
    let hashed = hash(raw).await?;
    let now = now();
    let mut tx = state.db.begin().await?;
    let user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, email, password, phone, is_active, must_change_password, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, TRUE, TRUE, $5, $5) RETURNING id",
    )
    .bind(&dto.name)
    .bind(&email)
    .bind(&hashed)
    .bind(&dto.phone)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2)")
        .bind(user_id)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    if let Some(classroom_id) = dto.classroom_id {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM classrooms WHERE id = $1)")
                .bind(classroom_id)
                .fetch_one(&mut *tx)
                .await?;
        if !exists {
            return Err(AppError::bad_request(format!(
                "Classroom not found with id: {classroom_id}"
            )));
        }
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO students (user_id, classroom_id, nis, nisn, birth_date, gender, address, photo, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9) RETURNING id",
    )
    .bind(user_id)
    .bind(dto.classroom_id)
    .bind(&nis)
    .bind(&dto.nisn)
    .bind(dto.birth_date)
    .bind(&dto.gender)
    .bind(&dto.address)
    .bind(&dto.photo)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "user.student.created",
        Some(("student", id)),
        json!({ "email": email, "temporaryPasswordIssued": temporary_password.is_some() }),
    )
    .await;
    Ok(Reply::created(
        Created {
            account: find_student(&state, id).await?,
            temporary_password,
        },
        "Student created successfully",
    ))
}

async fn update_student(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<StudentDto>,
) -> AppResult<Reply<StudentResponse>> {
    principal.require(&[Role::Admin])?;
    let current = find_student(&state, id).await?;
    let email = dto.email.clone().unwrap_or_default();
    let nis = dto.nis.clone().unwrap_or_default();
    if current.email != email && email_exists(&state, &email).await? {
        return Err(AppError::bad_request(format!(
            "Email is already registered: {email}"
        )));
    }
    if current.nis != nis {
        let taken: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM students WHERE nis = $1)")
                .bind(&nis)
                .fetch_one(&state.db)
                .await?;
        if taken {
            return Err(AppError::bad_request(format!(
                "NIS is already registered: {nis}"
            )));
        }
    }
    let password_reset = !is_blank(&dto.password);
    let new_hash = if is_blank(&dto.password) {
        None
    } else {
        Some(hash(dto.password.clone().unwrap_or_default()).await?)
    };
    if let Some(classroom_id) = dto.classroom_id
        && !classroom_exists(&state, classroom_id).await?
    {
        return Err(AppError::bad_request(format!(
            "Classroom not found with id: {classroom_id}"
        )));
    }
    let now = now();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE users SET name = $1, email = $2, phone = $3, \
         password = COALESCE($4, password), must_change_password = CASE WHEN $4 IS NULL THEN must_change_password ELSE TRUE END, \
         updated_at = $5 WHERE id = $6",
    )
    .bind(&dto.name)
    .bind(&email)
    .bind(&dto.phone)
    .bind(&new_hash)
    .bind(now)
    .bind(current.user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE students SET classroom_id = $1, nis = $2, nisn = $3, birth_date = $4, gender = $5, address = $6, \
         photo = COALESCE($7, photo), updated_at = $8 WHERE id = $9",
    )
    .bind(dto.classroom_id)
    .bind(&nis)
    .bind(&dto.nisn)
    .bind(dto.birth_date)
    .bind(&dto.gender)
    .bind(&dto.address)
    .bind(&dto.photo)
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "user.student.updated",
        Some(("student", id)),
        json!({ "email": email, "passwordReset": password_reset }),
    )
    .await;
    Ok(Reply::ok(
        find_student(&state, id).await?,
        "Student updated successfully",
    ))
}

async fn delete_student(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin])?;
    let student = find_student(&state, id).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM students WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(student.user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "user.student.deleted",
        Some(("student", id)),
        json!({ "email": student.email }),
    )
    .await;
    Ok(Reply::done("Student deleted successfully"))
}

async fn import_students(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    form: Form,
) -> AppResult<Reply<Value>> {
    principal.require(STAFF)?;
    let classroom_id = match form
        .text("classroomId")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            raw.parse::<i64>()
                .map_err(|_| AppError::bad_request(format!("Invalid classroomId: {raw}")))?,
        ),
        None => None,
    };
    if let Some(cid) = classroom_id
        && !classroom_exists(&state, cid).await?
    {
        return Err(AppError::bad_request(format!(
            "Classroom not found with id: {cid}"
        )));
    }
    let role = role_id(&state.db, ROLE_STUDENT)
        .await?
        .ok_or_else(|| AppError::conflict("ROLE_STUDENT not found"))?;
    let file = form
        .file("file")
        .filter(|f| !f.is_empty())
        .ok_or_else(|| AppError::bad_request("File cannot be empty"))?;
    let name = file.file_name.clone().unwrap_or_default().to_lowercase();
    if !name.ends_with(".xlsx") && !name.ends_with(".xls") {
        return Err(AppError::bad_request(
            "Invalid file format. Only Excel files (.xlsx, .xls) are allowed.",
        ));
    }
    if file.size() > 10 * 1024 * 1024 {
        return Err(AppError::bad_request("Excel file size exceeds 10MB limit."));
    }
    let sheet = Sheet::open(&file.bytes)
        .map_err(|e| AppError::runtime(format!("Failed to read Excel file: {e}")))?;
    let total_rows = sheet.last_row_num();
    if total_rows > 1000 {
        return Err(AppError::bad_request(format!(
            "Excel file contains too many rows ({total_rows}). Maximum limit is 1,000 students per batch import."
        )));
    }
    let mut errors: Vec<String> = Vec::new();
    let mut tx = state.db.begin().await?;

    // 1. Validate every row first, so passwords are only generated for rows that will be inserted.
    // Row 0 is the header: [Name, Email, NIS, NISN, Gender (M/F), Phone, Address]
    let mut rows: Vec<ImportRow> = Vec::new();
    let mut seen_emails: HashSet<String> = HashSet::new();
    let mut seen_nis: HashSet<String> = HashSet::new();
    for r in 1..=total_rows {
        if sheet.row_is_missing(r) {
            continue;
        }
        let cell = |c: u32| sheet.text(r, c).trim().to_string();
        let (name, email, nis, nisn) = (cell(0), cell(1), cell(2), cell(3));
        let gender_str = cell(4).to_uppercase();
        let (phone, address) = (cell(5), cell(6));
        if name.is_empty() || email.is_empty() || nis.is_empty() {
            continue;
        }
        let email_taken: bool = seen_emails.contains(&email)
            || sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE email = $1)")
                .bind(&email)
                .fetch_one(&mut *tx)
                .await?;
        if email_taken {
            errors.push(format!("Row {}: Email {} already exists", r + 1, email));
            continue;
        }
        let nis_taken: bool = seen_nis.contains(&nis)
            || sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM students WHERE nis = $1)")
                .bind(&nis)
                .fetch_one(&mut *tx)
                .await?;
        if nis_taken {
            errors.push(format!("Row {}: NIS {} already exists", r + 1, nis));
            continue;
        }
        let gender = if matches!(gender_str.as_str(), "F" | "P" | "FEMALE" | "PEREMPUAN") {
            "F"
        } else {
            "M"
        };
        seen_emails.insert(email.clone());
        seen_nis.insert(nis.clone());
        rows.push(ImportRow {
            row: r + 1,
            name,
            email,
            nis,
            nisn,
            gender,
            phone,
            address,
            password: generate_temporary_password(),
        });
    }

    // 2. One random password per account. BCrypt is slow on purpose, so hash on all cores.
    let parallelism = std::thread::available_parallelism().map_or(4, |n| n.get());
    let passwords: Vec<String> = rows.iter().map(|row| row.password.clone()).collect();
    let hashes: Vec<AppResult<String>> = futures::stream::iter(passwords)
        .map(hash)
        .buffered(parallelism)
        .collect()
        .await;

    // 3. Insert, one savepoint per row so a failing row does not cancel the others.
    let mut success_count = 0;
    let mut credentials: Vec<Value> = Vec::new();
    for (row, hashed) in rows.iter().zip(hashes) {
        let hashed = hashed?;
        let now = now();
        let result: Result<(), sqlx::Error> = async {
            let mut sp = sqlx::Connection::begin(&mut *tx).await?;
            let user_id: i64 = sqlx::query_scalar(
                "INSERT INTO users (name, email, password, phone, is_active, must_change_password, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, TRUE, TRUE, $5, $5) RETURNING id",
            )
            .bind(&row.name)
            .bind(&row.email)
            .bind(&hashed)
            .bind((!row.phone.is_empty()).then_some(&row.phone))
            .bind(now)
            .fetch_one(&mut *sp)
            .await?;
            sqlx::query("INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2)").bind(user_id).bind(role).execute(&mut *sp).await?;
            sqlx::query(
                "INSERT INTO students (user_id, classroom_id, nis, nisn, gender, address, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
            )
            .bind(user_id)
            .bind(classroom_id)
            .bind(&row.nis)
            .bind((!row.nisn.is_empty()).then_some(&row.nisn))
            .bind(row.gender)
            .bind((!row.address.is_empty()).then_some(&row.address))
            .bind(now)
            .execute(&mut *sp)
            .await?;
            sp.commit().await
        }
        .await;
        match result {
            Ok(()) => {
                success_count += 1;
                credentials.push(json!({
                    "row": row.row,
                    "name": row.name,
                    "email": row.email,
                    "nis": row.nis,
                    "temporaryPassword": row.password,
                }));
            }
            Err(e) => errors.push(format!("Row {} error: {}", row.row, e)),
        }
    }
    tx.commit().await?;
    let error_count = errors.len();
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "user.students.imported",
        classroom_id.map(|cid| ("classroom", cid)),
        json!({ "successCount": success_count, "errorCount": error_count }),
    )
    .await;
    Ok(Reply::ok(
        json!({
            "successCount": success_count,
            "errorCount": error_count,
            "errors": errors,
            // Shown once to the admin, who hands each student their own slip.
            "credentials": credentials,
        }),
        "Excel import completed",
    ))
}

/// One validated spreadsheet row waiting to be inserted.
struct ImportRow {
    row: u32,
    name: String,
    email: String,
    nis: String,
    nisn: String,
    gender: &'static str,
    phone: String,
    address: String,
    password: String,
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct ExamCardRow {
    student_id: i64,
    name: String,
    nis: String,
    nisn: Option<String>,
    gender: String,
    birth_date: Option<NaiveDate>,
    classroom_name: String,
    academic_year: String,
    barcode_data: String,
}

async fn exam_cards(
    State(state): State<AppState>,
    principal: Principal,
    Query(filter): Query<ClassroomFilter>,
) -> AppResult<Reply<Vec<ExamCardRow>>> {
    principal.require(STAFF)?;
    let rows = sqlx::query_as::<_, ExamCardRow>(
        "SELECT s.id AS student_id, u.name, s.nis, s.nisn, s.gender, s.birth_date, \
         COALESCE(c.name, '-') AS classroom_name, COALESCE(c.academic_year, '-') AS academic_year, \
         'EXAM-' || s.nis || '-' || COALESCE(s.nisn, '0') AS barcode_data \
         FROM students s JOIN users u ON u.id = s.user_id LEFT JOIN classrooms c ON c.id = s.classroom_id \
         WHERE ($1::bigint IS NULL OR s.classroom_id = $1) ORDER BY s.id",
    )
    .bind(filter.classroom_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Exam cards fetched successfully"))
}

// ---------------------------------------------------------------------------------------------
// Teachers
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeacherDto {
    name: Option<String>,
    email: Option<String>,
    password: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    phone: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    nip: Option<String>,
    address: Option<String>,
    photo: Option<String>,
}

impl Validate for TeacherDto {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("name", &self.name, "Name is required");
        v.email("email", &self.email, "Invalid email format");
        v.not_blank("email", &self.email, "Email is required");
        v.size(
            "password",
            &self.password,
            0,
            72,
            "Password must be at most 72 characters",
        );
        v.not_blank("nip", &self.nip, "NIP is required");
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TeacherResponse {
    id: i64,
    user_id: i64,
    name: String,
    email: String,
    phone: Option<String>,
    nip: String,
    address: Option<String>,
    photo: Option<String>,
    active: bool,
    created_at: NaiveDateTime,
}

const TEACHER_SELECT: &str = "SELECT t.id, t.user_id, u.name, u.email, u.phone, t.nip, t.address, t.photo, \
    u.is_active AS active, t.created_at FROM teachers t JOIN users u ON u.id = t.user_id";

async fn find_teacher(state: &AppState, id: i64) -> AppResult<TeacherResponse> {
    sqlx::query_as::<_, TeacherResponse>(sqlx::AssertSqlSafe(format!(
        "{TEACHER_SELECT} WHERE t.id = $1"
    )))
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::bad_request(format!("Teacher not found with id: {id}")))
}

async fn list_teachers(
    State(state): State<AppState>,
    principal: Principal,
) -> AppResult<Reply<Vec<TeacherResponse>>> {
    principal.require(STAFF)?;
    let rows = sqlx::query_as::<_, TeacherResponse>(sqlx::AssertSqlSafe(format!(
        "{TEACHER_SELECT} ORDER BY t.id"
    )))
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Teachers fetched successfully"))
}

async fn get_teacher(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<TeacherResponse>> {
    principal.require(STAFF)?;
    Ok(Reply::ok(
        find_teacher(&state, id).await?,
        "Teacher details",
    ))
}

async fn nip_taken(state: &AppState, nip: &str) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM teachers WHERE nip = $1)")
            .bind(nip)
            .fetch_one(&state.db)
            .await?,
    )
}

async fn create_teacher(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    ValidJson(dto): ValidJson<TeacherDto>,
) -> AppResult<Reply<Created<TeacherResponse>>> {
    principal.require(&[Role::Admin])?;
    let email = dto.email.clone().unwrap_or_default();
    let nip = dto.nip.clone().unwrap_or_default();
    if email_exists(&state, &email).await? {
        return Err(AppError::bad_request(format!(
            "Email is already registered: {email}"
        )));
    }
    if nip_taken(&state, &nip).await? {
        return Err(AppError::bad_request(format!(
            "NIP is already registered: {nip}"
        )));
    }
    let role = role_id(&state.db, ROLE_TEACHER)
        .await?
        .ok_or_else(|| AppError::conflict("ROLE_TEACHER not found"))?;
    let (raw, temporary_password) = initial_password(&dto.password);
    let hashed = hash(raw).await?;
    let now = now();
    let mut tx = state.db.begin().await?;
    let user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, email, password, phone, is_active, must_change_password, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, TRUE, TRUE, $5, $5) RETURNING id",
    )
    .bind(&dto.name)
    .bind(&email)
    .bind(&hashed)
    .bind(&dto.phone)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2)")
        .bind(user_id)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO teachers (user_id, nip, address, photo, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $5) RETURNING id",
    )
    .bind(user_id)
    .bind(&nip)
    .bind(&dto.address)
    .bind(&dto.photo)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "user.teacher.created",
        Some(("teacher", id)),
        json!({ "email": email, "temporaryPasswordIssued": temporary_password.is_some() }),
    )
    .await;
    Ok(Reply::created(
        Created {
            account: find_teacher(&state, id).await?,
            temporary_password,
        },
        "Teacher created successfully",
    ))
}

async fn update_teacher(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<TeacherDto>,
) -> AppResult<Reply<TeacherResponse>> {
    principal.require(&[Role::Admin])?;
    let current = find_teacher(&state, id).await?;
    let email = dto.email.clone().unwrap_or_default();
    let nip = dto.nip.clone().unwrap_or_default();
    if current.email != email && email_exists(&state, &email).await? {
        return Err(AppError::bad_request(format!(
            "Email is already registered: {email}"
        )));
    }
    if current.nip != nip && nip_taken(&state, &nip).await? {
        return Err(AppError::bad_request(format!(
            "NIP is already registered: {nip}"
        )));
    }
    let password_reset = !is_blank(&dto.password);
    let new_hash = if is_blank(&dto.password) {
        None
    } else {
        Some(hash(dto.password.clone().unwrap_or_default()).await?)
    };
    let now = now();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE users SET name = $1, email = $2, phone = $3, \
         password = COALESCE($4, password), must_change_password = CASE WHEN $4 IS NULL THEN must_change_password ELSE TRUE END, \
         updated_at = $5 WHERE id = $6",
    )
    .bind(&dto.name)
    .bind(&email)
    .bind(&dto.phone)
    .bind(&new_hash)
    .bind(now)
    .bind(current.user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE teachers SET nip = $1, address = $2, photo = COALESCE($3, photo), updated_at = $4 WHERE id = $5")
        .bind(&nip)
        .bind(&dto.address)
        .bind(&dto.photo)
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "user.teacher.updated",
        Some(("teacher", id)),
        json!({ "email": email, "passwordReset": password_reset }),
    )
    .await;
    Ok(Reply::ok(
        find_teacher(&state, id).await?,
        "Teacher updated successfully",
    ))
}

async fn delete_teacher(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin])?;
    let teacher = find_teacher(&state, id).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM teachers WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(teacher.user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    audit::record(
        &state.db,
        &Actor::of(&principal, &ip),
        "user.teacher.deleted",
        Some(("teacher", id)),
        json!({ "email": teacher.email }),
    )
    .await;
    Ok(Reply::done("Teacher deleted successfully"))
}
