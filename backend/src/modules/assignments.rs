//! Assignments, submissions (with file upload), grading and discussions.

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::common::de;
use crate::common::error::{AppError, AppResult};
use crate::common::lookup::{StudentRef, student_for_user, teacher_id_for_user};
use crate::common::multipart::Form;
use crate::common::response::Reply;
use crate::common::time::{now, opt_datetime};
use crate::common::validation::{ValidJson, Validate, Validator};
use crate::security::principal::{Principal, Role};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/assignments", get(list).post(create))
        .route(
            "/api/v1/assignments/{id}",
            get(get_one).put(update).delete(delete),
        )
        .route("/api/v1/assignments/{id}/submit", post(submit))
        .route("/api/v1/assignments/{id}/submissions", get(submissions))
        .route(
            "/api/v1/assignments/submissions/{submission_id}/grade",
            post(grade),
        )
        .route(
            "/api/v1/assignments/{id}/discussions",
            get(discussions).post(post_discussion),
        )
}

/// Status of assignments and exams: draft, published or closed.
pub fn status_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value: Option<String> = Option::deserialize(d)?;
    match value.as_deref() {
        None => Ok(None),
        Some(s @ ("draft" | "published" | "closed")) => Ok(Some(s.to_string())),
        Some(other) => Err(serde::de::Error::custom(format!("invalid status: {other}"))),
    }
}

fn default_status() -> Option<String> {
    Some("draft".into())
}

fn default_max_score() -> Option<i32> {
    Some(100)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssignmentDto {
    #[serde(default, deserialize_with = "de::opt_i64")]
    subject_id: Option<i64>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    classroom_id: Option<i64>,
    title: Option<String>,
    description: Option<String>,
    instructions: Option<String>,
    #[serde(default = "default_max_score", deserialize_with = "de::opt_i32")]
    max_score: Option<i32>,
    #[serde(default, deserialize_with = "opt_datetime::deserialize")]
    due_date: Option<NaiveDateTime>,
    #[serde(default, deserialize_with = "de::opt_bool")]
    allow_late_submission: Option<bool>,
    #[serde(default = "default_status", deserialize_with = "status_value")]
    status: Option<String>,
}

impl Validate for AssignmentDto {
    fn validate(&self, v: &mut Validator) {
        v.not_null("subjectId", &self.subject_id, "Subject ID is required");
        v.not_null(
            "classroomId",
            &self.classroom_id,
            "Classroom ID is required",
        );
        v.not_blank("title", &self.title, "Title is required");
        v.not_null("dueDate", &self.due_date, "Due date is required");
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AssignmentResponse {
    id: i64,
    teacher_id: i64,
    teacher_name: String,
    subject_id: i64,
    subject_name: String,
    classroom_id: i64,
    classroom_name: String,
    title: String,
    description: Option<String>,
    instructions: Option<String>,
    max_score: i32,
    due_date: NaiveDateTime,
    allow_late_submission: bool,
    status: String,
    created_at: NaiveDateTime,
    has_submitted: bool,
    student_score: Option<i32>,
    student_submission_status: Option<String>,
    student_submitted_at: Option<NaiveDateTime>,
    #[serde(skip)]
    teacher_user_id: i64,
}

/// `$1` is the student id for the submission columns (NULL for staff).
const SELECT: &str = "SELECT a.id, a.teacher_id, tu.name AS teacher_name, a.subject_id, s.name AS subject_name, \
    a.classroom_id, c.name AS classroom_name, a.title, a.description, a.instructions, a.max_score, a.due_date, \
    a.allow_late_submission, a.status, a.created_at, (sub.id IS NOT NULL) AS has_submitted, sub.score AS student_score, \
    sub.status AS student_submission_status, sub.submitted_at AS student_submitted_at, t.user_id AS teacher_user_id \
    FROM assignments a JOIN teachers t ON t.id = a.teacher_id JOIN users tu ON tu.id = t.user_id \
    JOIN subjects s ON s.id = a.subject_id JOIN classrooms c ON c.id = a.classroom_id \
    LEFT JOIN assignment_submissions sub ON sub.assignment_id = a.id AND sub.student_id = $1";

async fn find(
    state: &AppState,
    id: i64,
    student_id: Option<i64>,
) -> AppResult<Option<AssignmentResponse>> {
    Ok(
        sqlx::query_as::<_, AssignmentResponse>(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE a.id = $2"
        )))
        .bind(student_id)
        .bind(id)
        .fetch_optional(&state.db)
        .await?,
    )
}

async fn require_student(state: &AppState, principal: &Principal) -> AppResult<StudentRef> {
    student_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| AppError::bad_request("Student profile not found"))
}

async fn list(
    State(state): State<AppState>,
    principal: Principal,
) -> AppResult<Reply<Vec<AssignmentResponse>>> {
    let rows =
        if principal.is_admin() {
            sqlx::query_as::<_, AssignmentResponse>(sqlx::AssertSqlSafe(format!(
                "{SELECT} ORDER BY a.id"
            )))
            .bind(None::<i64>)
            .fetch_all(&state.db)
            .await?
        } else if principal.is_teacher() {
            let teacher_id = teacher_id_for_user(&state.db, principal.id)
                .await?
                .ok_or_else(|| AppError::bad_request("Teacher profile not found"))?;
            sqlx::query_as::<_, AssignmentResponse>(sqlx::AssertSqlSafe(format!(
                "{SELECT} WHERE a.teacher_id = $2 ORDER BY a.id"
            )))
            .bind(None::<i64>)
            .bind(teacher_id)
            .fetch_all(&state.db)
            .await?
        } else {
            let student = require_student(&state, &principal).await?;
            match student.classroom_id {
                None => Vec::new(),
                Some(cid) => sqlx::query_as::<_, AssignmentResponse>(sqlx::AssertSqlSafe(format!(
                    "{SELECT} WHERE a.classroom_id = $2 AND a.status = 'published' ORDER BY a.id"
                )))
                .bind(Some(student.id))
                .bind(cid)
                .fetch_all(&state.db)
                .await?,
            }
        };
    Ok(Reply::ok(rows, "Assignments fetched successfully"))
}

async fn get_one(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<AssignmentResponse>> {
    let not_found = || AppError::bad_request(format!("Assignment not found with id: {id}"));
    if principal.is_admin() || principal.is_teacher() {
        return Ok(Reply::ok(
            find(&state, id, None).await?.ok_or_else(not_found)?,
            "Assignment details",
        ));
    }
    let assignment = find(&state, id, None).await?.ok_or_else(not_found)?;
    let student = require_student(&state, &principal).await?;
    if assignment.status != "published" {
        return Err(AppError::forbidden("Assignment is not published"));
    }
    if student.classroom_id != Some(assignment.classroom_id) {
        return Err(AppError::forbidden("Assignment is not for your class"));
    }
    let assignment = find(&state, id, Some(student.id))
        .await?
        .ok_or_else(not_found)?;
    Ok(Reply::ok(assignment, "Assignment details"))
}

async fn check_refs(state: &AppState, dto: &AssignmentDto) -> AppResult<()> {
    let subject_id = dto.subject_id.unwrap_or_default();
    let classroom_id = dto.classroom_id.unwrap_or_default();
    let subject: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM subjects WHERE id = $1)")
        .bind(subject_id)
        .fetch_one(&state.db)
        .await?;
    if !subject {
        return Err(AppError::bad_request(format!(
            "Subject not found: {subject_id}"
        )));
    }
    let classroom: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM classrooms WHERE id = $1)")
            .bind(classroom_id)
            .fetch_one(&state.db)
            .await?;
    if !classroom {
        return Err(AppError::bad_request(format!(
            "Classroom not found: {classroom_id}"
        )));
    }
    Ok(())
}

async fn create(
    State(state): State<AppState>,
    principal: Principal,
    ValidJson(dto): ValidJson<AssignmentDto>,
) -> AppResult<Reply<AssignmentResponse>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    let teacher_id = teacher_id_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| AppError::bad_request("Teacher profile not found"))?;
    check_refs(&state, &dto).await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO assignments (teacher_id, subject_id, classroom_id, title, description, instructions, max_score, \
         due_date, allow_late_submission, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11) RETURNING id",
    )
    .bind(teacher_id)
    .bind(dto.subject_id)
    .bind(dto.classroom_id)
    .bind(&dto.title)
    .bind(&dto.description)
    .bind(&dto.instructions)
    .bind(dto.max_score)
    .bind(dto.due_date)
    .bind(dto.allow_late_submission.unwrap_or(false))
    .bind(&dto.status)
    .bind(now())
    .fetch_one(&state.db)
    .await?;
    let assignment = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::internal("assignment vanished"))?;
    Ok(Reply::created(
        assignment,
        "Assignment created successfully",
    ))
}

async fn owned(state: &AppState, principal: &Principal, id: i64) -> AppResult<AssignmentResponse> {
    let assignment = find(state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Assignment not found: {id}")))?;
    check_owner(principal, &assignment)?;
    Ok(assignment)
}

fn check_owner(principal: &Principal, assignment: &AssignmentResponse) -> AppResult<()> {
    if !principal.is_admin() && assignment.teacher_user_id != principal.id {
        return Err(AppError::forbidden(
            "You are not authorized for this assignment",
        ));
    }
    Ok(())
}

async fn update(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<AssignmentDto>,
) -> AppResult<Reply<AssignmentResponse>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    owned(&state, &principal, id).await?;
    check_refs(&state, &dto).await?;
    sqlx::query(
        "UPDATE assignments SET subject_id = $1, classroom_id = $2, title = $3, description = $4, instructions = $5, \
         max_score = $6, due_date = $7, allow_late_submission = $8, status = $9, updated_at = $10 WHERE id = $11",
    )
    .bind(dto.subject_id)
    .bind(dto.classroom_id)
    .bind(&dto.title)
    .bind(&dto.description)
    .bind(&dto.instructions)
    .bind(dto.max_score)
    .bind(dto.due_date)
    .bind(dto.allow_late_submission.unwrap_or(false))
    .bind(&dto.status)
    .bind(now())
    .bind(id)
    .execute(&state.db)
    .await?;
    let assignment = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::internal("assignment vanished"))?;
    Ok(Reply::ok(assignment, "Assignment updated successfully"))
}

async fn delete(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    owned(&state, &principal, id).await?;
    sqlx::query("DELETE FROM assignments WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Reply::done("Assignment deleted successfully"))
}

// ---------------------------------------------------------------------------------------------
// Submissions
// ---------------------------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionResponse {
    id: i64,
    assignment_id: i64,
    student_id: i64,
    student_name: String,
    student_nis: String,
    file_path: Option<String>,
    notes: Option<String>,
    score: Option<i32>,
    feedback: Option<String>,
    status: String,
    submitted_at: NaiveDateTime,
    graded_at: Option<NaiveDateTime>,
}

const SUBMISSION_SELECT: &str = "SELECT sub.id, sub.assignment_id, sub.student_id, u.name AS student_name, \
    s.nis AS student_nis, sub.file_path, sub.notes, sub.score, sub.feedback, sub.status, sub.submitted_at, sub.graded_at \
    FROM assignment_submissions sub JOIN students s ON s.id = sub.student_id JOIN users u ON u.id = s.user_id";

async fn find_submission(state: &AppState, id: i64) -> AppResult<Option<SubmissionResponse>> {
    Ok(
        sqlx::query_as::<_, SubmissionResponse>(sqlx::AssertSqlSafe(format!(
            "{SUBMISSION_SELECT} WHERE sub.id = $1"
        )))
        .bind(id)
        .fetch_optional(&state.db)
        .await?,
    )
}

async fn submit(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    form: Form,
) -> AppResult<Reply<SubmissionResponse>> {
    principal.require(&[Role::Student])?;
    let student = require_student(&state, &principal).await?;
    let assignment = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Assignment not found: {id}")))?;
    let now = now();
    if now > assignment.due_date && !assignment.allow_late_submission {
        return Err(AppError::conflict(
            "Submission deadline has passed and late submissions are not allowed.",
        ));
    }
    if student.classroom_id != Some(assignment.classroom_id) {
        return Err(AppError::forbidden("This assignment is not for your class"));
    }
    if assignment.status != "published" {
        return Err(AppError::forbidden("Assignment is not published"));
    }
    let existing: Option<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT id, status, file_path FROM assignment_submissions WHERE assignment_id = $1 AND student_id = $2",
    )
    .bind(id)
    .bind(student.id)
    .fetch_optional(&state.db)
    .await?;
    if let Some((_, status, _)) = &existing
        && status == "graded"
    {
        return Err(AppError::conflict(
            "Tugas sudah dinilai dan tidak dapat dikirim ulang",
        ));
    }
    let stored = match form.file("file").filter(|f| !f.is_empty()) {
        Some(file) => Some(state.storage.store_file(file, "submissions").await?),
        None => None,
    };
    let notes = form.text("notes");
    let submission_id: i64 = match &existing {
        Some((sid, _, old_path)) => {
            if stored.is_some() {
                state.storage.delete(old_path.as_deref()).await;
            }
            sqlx::query(
                "UPDATE assignment_submissions SET file_path = COALESCE($1, file_path), notes = $2, status = 'submitted', \
                 submitted_at = $3 WHERE id = $4",
            )
            .bind(&stored)
            .bind(&notes)
            .bind(now)
            .bind(sid)
            .execute(&state.db)
            .await?;
            *sid
        }
        None => sqlx::query_scalar(
            "INSERT INTO assignment_submissions (assignment_id, student_id, file_path, notes, status, submitted_at) \
             VALUES ($1, $2, $3, $4, 'submitted', $5) RETURNING id",
        )
        .bind(id)
        .bind(student.id)
        .bind(&stored)
        .bind(&notes)
        .bind(now)
        .fetch_one(&state.db)
        .await?,
    };
    let submission = find_submission(&state, submission_id)
        .await?
        .ok_or_else(|| AppError::internal("submission vanished"))?;
    Ok(Reply::ok(submission, "Assignment submitted successfully"))
}

async fn submissions(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<Vec<SubmissionResponse>>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    owned(&state, &principal, id).await?;
    let rows = sqlx::query_as::<_, SubmissionResponse>(sqlx::AssertSqlSafe(format!(
        "{SUBMISSION_SELECT} WHERE sub.assignment_id = $1 ORDER BY sub.id"
    )))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Submissions fetched successfully"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeSubmissionDto {
    #[serde(default, deserialize_with = "de::opt_i64")]
    score: Option<i64>,
    feedback: Option<String>,
}

impl Validate for GradeSubmissionDto {
    fn validate(&self, v: &mut Validator) {
        v.not_null("score", &self.score, "Score is required");
        v.min_i64("score", self.score, 0, "Score must be at least 0");
        v.max_i64("score", self.score, 100, "Score cannot exceed 100");
    }
}

async fn grade(
    State(state): State<AppState>,
    principal: Principal,
    Path(submission_id): Path<i64>,
    ValidJson(dto): ValidJson<GradeSubmissionDto>,
) -> AppResult<Reply<SubmissionResponse>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    let submission = find_submission(&state, submission_id)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Submission not found: {submission_id}")))?;
    let assignment = find(&state, submission.assignment_id, None)
        .await?
        .ok_or_else(|| AppError::internal("assignment vanished"))?;
    check_owner(&principal, &assignment)?;
    let score = dto.score.unwrap_or_default();
    if score > assignment.max_score as i64 {
        return Err(AppError::bad_request(format!(
            "Score cannot exceed the assignment max score ({})",
            assignment.max_score
        )));
    }
    sqlx::query("UPDATE assignment_submissions SET score = $1, feedback = $2, status = 'graded', graded_at = $3 WHERE id = $4")
        .bind(score as i32)
        .bind(&dto.feedback)
        .bind(now())
        .bind(submission_id)
        .execute(&state.db)
        .await?;
    let submission = find_submission(&state, submission_id)
        .await?
        .ok_or_else(|| AppError::internal("submission vanished"))?;
    Ok(Reply::ok(submission, "Submission graded successfully"))
}

// ---------------------------------------------------------------------------------------------
// Discussions
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscussionDto {
    message: Option<String>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    parent_id: Option<i64>,
}

impl Validate for DiscussionDto {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("message", &self.message, "Message cannot be empty");
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DiscussionResponse {
    id: i64,
    assignment_id: i64,
    user_id: i64,
    user_name: String,
    user_role: String,
    message: String,
    created_at: NaiveDateTime,
    replies: Vec<DiscussionResponse>,
}

#[derive(sqlx::FromRow)]
struct DiscussionRow {
    id: i64,
    assignment_id: i64,
    user_id: i64,
    user_name: String,
    user_role: Option<String>,
    parent_id: Option<i64>,
    message: String,
    created_at: NaiveDateTime,
}

const DISCUSSION_SELECT: &str = "SELECT d.id, d.assignment_id, d.user_id, u.name AS user_name, \
    (SELECT r.name FROM user_roles ur JOIN roles r ON r.id = ur.role_id WHERE ur.user_id = u.id ORDER BY r.id LIMIT 1) AS user_role, \
    d.parent_id, d.message, d.created_at FROM assignment_discussions d JOIN users u ON u.id = d.user_id";

fn build_tree(
    id: i64,
    rows: &HashMap<i64, &DiscussionRow>,
    children: &HashMap<i64, Vec<i64>>,
) -> DiscussionResponse {
    let row = rows[&id];
    DiscussionResponse {
        id: row.id,
        assignment_id: row.assignment_id,
        user_id: row.user_id,
        user_name: row.user_name.clone(),
        user_role: row.user_role.clone().unwrap_or_else(|| "STUDENT".into()),
        message: row.message.clone(),
        created_at: row.created_at,
        replies: children
            .get(&id)
            .map(|ids| ids.iter().map(|c| build_tree(*c, rows, children)).collect())
            .unwrap_or_default(),
    }
}

/// Admins, the owning teacher, and students of the class (published assignments only).
async fn check_access(
    state: &AppState,
    principal: &Principal,
    assignment: &AssignmentResponse,
) -> AppResult<()> {
    if principal.is_admin() {
        return Ok(());
    }
    if principal.is_teacher() {
        if assignment.teacher_user_id != principal.id {
            return Err(AppError::forbidden(
                "You are not authorized for this assignment",
            ));
        }
        return Ok(());
    }
    let student = require_student(state, principal).await?;
    if assignment.status != "published" {
        return Err(AppError::forbidden("Assignment is not published"));
    }
    if student.classroom_id != Some(assignment.classroom_id) {
        return Err(AppError::forbidden(
            "This assignment is not accessible to your classroom",
        ));
    }
    Ok(())
}

async fn discussions(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<Vec<DiscussionResponse>>> {
    let assignment = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Assignment not found with id: {id}")))?;
    check_access(&state, &principal, &assignment).await?;
    let rows = sqlx::query_as::<_, DiscussionRow>(sqlx::AssertSqlSafe(format!(
        "{DISCUSSION_SELECT} WHERE d.assignment_id = $1 ORDER BY d.created_at, d.id"
    )))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    let by_id: HashMap<i64, &DiscussionRow> = rows.iter().map(|r| (r.id, r)).collect();
    let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
    for row in &rows {
        if let Some(parent) = row.parent_id {
            children.entry(parent).or_default().push(row.id);
        }
    }
    let tree = rows
        .iter()
        .filter(|r| r.parent_id.is_none())
        .map(|r| build_tree(r.id, &by_id, &children))
        .collect();
    Ok(Reply::ok(tree, "Discussions fetched"))
}

async fn post_discussion(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<DiscussionDto>,
) -> AppResult<Reply<DiscussionResponse>> {
    let assignment = find(&state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Assignment not found with id: {id}")))?;
    check_access(&state, &principal, &assignment).await?;
    if let Some(parent_id) = dto.parent_id {
        let parent_assignment: Option<i64> =
            sqlx::query_scalar("SELECT assignment_id FROM assignment_discussions WHERE id = $1")
                .bind(parent_id)
                .fetch_optional(&state.db)
                .await?;
        match parent_assignment {
            None => return Err(AppError::bad_request("Parent discussion not found")),
            Some(aid) if aid != id => {
                return Err(AppError::bad_request(
                    "Parent discussion does not belong to this assignment",
                ));
            }
            _ => {}
        }
    }
    let now = now();
    let new_id: i64 = sqlx::query_scalar(
        "INSERT INTO assignment_discussions (assignment_id, user_id, parent_id, message, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5) RETURNING id",
    )
    .bind(id)
    .bind(principal.id)
    .bind(dto.parent_id)
    .bind(&dto.message)
    .bind(now)
    .fetch_one(&state.db)
    .await?;
    let row = sqlx::query_as::<_, DiscussionRow>(sqlx::AssertSqlSafe(format!(
        "{DISCUSSION_SELECT} WHERE d.id = $1"
    )))
    .bind(new_id)
    .fetch_one(&state.db)
    .await?;
    let by_id: HashMap<i64, &DiscussionRow> = HashMap::from([(row.id, &row)]);
    Ok(Reply::ok(
        build_tree(row.id, &by_id, &HashMap::new()),
        "Comment posted",
    ))
}
