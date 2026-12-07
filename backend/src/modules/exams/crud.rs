//! Exams and their question bank.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{get, patch, post, put};
use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;

use crate::common::de;
use crate::common::error::{AppError, AppResult};
use crate::common::excel::Sheet;
use crate::common::lookup::{student_for_user, teacher_id_for_user};
use crate::common::multipart::Form;
use crate::common::response::Reply;
use crate::common::time::{now, opt_date, opt_datetime};
use crate::common::validation::{ValidJson, Validate, Validator};
use crate::modules::assignments::status_value;
use crate::security::principal::{Principal, Role};
use crate::state::AppState;

const STAFF: &[Role] = &[Role::Admin, Role::Teacher];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/exams", get(list).post(create))
        .route(
            "/api/v1/exams/{id}",
            get(get_one).put(update).delete(delete),
        )
        .route("/api/v1/exams/{id}/status", patch(update_status))
        .route(
            "/api/v1/exams/{id}/questions",
            get(questions).post(add_question),
        )
        .route(
            "/api/v1/exams/{id}/questions/{question_id}",
            put(update_question).delete(delete_question),
        )
        .route(
            "/api/v1/exams/{id}/questions/import-excel",
            post(import_questions),
        )
}

fn exam_type<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value: Option<String> = Option::deserialize(d)?;
    match value.as_deref() {
        None => Ok(None),
        Some(t @ ("quiz" | "uts" | "uas" | "praktik" | "tryout")) => Ok(Some(t.to_string())),
        Some(other) => Err(serde::de::Error::custom(format!(
            "invalid exam type: {other}"
        ))),
    }
}

fn question_type<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value: Option<String> = Option::deserialize(d)?;
    match value.as_deref() {
        None => Ok(None),
        Some(t @ ("multiple_choice" | "essay" | "short_answer" | "true_false")) => {
            Ok(Some(t.to_string()))
        }
        Some(other) => Err(serde::de::Error::custom(format!(
            "invalid question type: {other}"
        ))),
    }
}

fn difficulty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value: Option<String> = Option::deserialize(d)?;
    match value.as_deref() {
        None => Ok(None),
        Some(t @ ("easy" | "medium" | "hard")) => Ok(Some(t.to_string())),
        Some(other) => Err(serde::de::Error::custom(format!(
            "invalid difficulty: {other}"
        ))),
    }
}

fn some_quiz() -> Option<String> {
    Some("quiz".into())
}
fn some_60() -> Option<i32> {
    Some(60)
}
fn some_75() -> Option<i32> {
    Some(75)
}
fn some_draft() -> Option<String> {
    Some("draft".into())
}
fn some_1() -> Option<i32> {
    Some(1)
}
fn some_medium() -> Option<String> {
    Some("medium".into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExamDto {
    #[serde(default, deserialize_with = "de::opt_i64")]
    subject_id: Option<i64>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    classroom_id: Option<i64>,
    #[serde(default, deserialize_with = "de::opt_i64")]
    teacher_id: Option<i64>,
    title: Option<String>,
    description: Option<String>,
    #[serde(rename = "type", default = "some_quiz", deserialize_with = "exam_type")]
    kind: Option<String>,
    #[serde(default = "some_60", deserialize_with = "de::opt_i32")]
    duration_minutes: Option<i32>,
    #[serde(default = "some_75", deserialize_with = "de::opt_i32")]
    passing_score: Option<i32>,
    #[serde(default, deserialize_with = "opt_datetime::deserialize")]
    start_at: Option<NaiveDateTime>,
    #[serde(default, deserialize_with = "opt_datetime::deserialize")]
    end_at: Option<NaiveDateTime>,
    #[serde(default, deserialize_with = "opt_date::deserialize")]
    exam_date: Option<NaiveDate>,
    #[serde(default, deserialize_with = "de::opt_bool")]
    shuffle_questions: Option<bool>,
    #[serde(default, deserialize_with = "de::opt_bool")]
    shuffle_options: Option<bool>,
    #[serde(default, deserialize_with = "de::opt_bool")]
    show_result: Option<bool>,
    #[serde(default, deserialize_with = "de::opt_bool")]
    allow_retry: Option<bool>,
    #[serde(default = "some_draft", deserialize_with = "status_value")]
    status: Option<String>,
}

impl Validate for ExamDto {
    fn validate(&self, v: &mut Validator) {
        v.not_null("subjectId", &self.subject_id, "Subject ID is required");
        v.not_null(
            "classroomId",
            &self.classroom_id,
            "Classroom ID is required",
        );
        v.not_blank("title", &self.title, "Title is required");
        v.not_null(
            "durationMinutes",
            &self.duration_minutes,
            "Duration is required",
        );
        v.min_i64(
            "durationMinutes",
            self.duration_minutes.map(i64::from),
            1,
            "Duration must be at least 1 minute",
        );
        v.not_null(
            "passingScore",
            &self.passing_score,
            "Passing score is required",
        );
        v.min_i64(
            "passingScore",
            self.passing_score.map(i64::from),
            0,
            "Passing score must be between 0 and 100",
        );
        v.max_i64(
            "passingScore",
            self.passing_score.map(i64::from),
            100,
            "Passing score must be between 0 and 100",
        );
        v.not_null("startAt", &self.start_at, "Start time is required");
        v.not_null("endAt", &self.end_at, "End time is required");
        if let (Some(start), Some(end)) = (self.start_at, self.end_at) {
            if end <= start {
                v.add("endAfterStart", "End time must be after start time");
            } else if let Some(duration) = self.duration_minutes
                && duration as i64 > (end - start).num_minutes()
            {
                v.add(
                    "durationWithinWindow",
                    "Duration does not fit between start time and end time",
                );
            }
        }
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ExamResponse {
    pub id: i64,
    pub teacher_id: i64,
    pub teacher_name: String,
    pub subject_id: i64,
    pub subject_name: String,
    pub classroom_id: i64,
    pub classroom_name: String,
    pub title: String,
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub duration_minutes: i32,
    pub passing_score: i32,
    pub start_at: NaiveDateTime,
    pub end_at: NaiveDateTime,
    pub exam_date: Option<NaiveDate>,
    pub total_questions: i32,
    pub shuffle_questions: bool,
    pub shuffle_options: bool,
    pub show_result: bool,
    pub allow_retry: bool,
    pub status: String,
    pub created_at: NaiveDateTime,
    pub student_attempt_status: Option<String>,
    pub student_score: Option<i32>,
    pub student_passed: Option<bool>,
    pub current_attempt_id: Option<i64>,
    #[serde(skip)]
    pub teacher_user_id: i64,
}

/// `$1` is the student id for the attempt columns (NULL for staff). The score stays hidden from
/// the student until the exam shows results.
const SELECT: &str = "SELECT e.id, e.teacher_id, tu.name AS teacher_name, e.subject_id, s.name AS subject_name, \
    e.classroom_id, c.name AS classroom_name, e.title, e.description, e.type AS kind, e.duration_minutes, e.passing_score, \
    e.start_at, e.end_at, e.exam_date, e.total_questions, e.shuffle_questions, e.shuffle_options, e.show_result, \
    e.allow_retry, e.status, e.created_at, att.status AS student_attempt_status, \
    CASE WHEN e.show_result THEN att.score END AS student_score, \
    CASE WHEN e.show_result THEN att.is_passed END AS student_passed, \
    att.id AS current_attempt_id, t.user_id AS teacher_user_id \
    FROM examinations e JOIN teachers t ON t.id = e.teacher_id JOIN users tu ON tu.id = t.user_id \
    JOIN subjects s ON s.id = e.subject_id JOIN classrooms c ON c.id = e.classroom_id \
    LEFT JOIN LATERAL (SELECT a.id, a.status, a.score, a.is_passed FROM exam_attempts a \
        WHERE a.examination_id = e.id AND a.student_id = $1 ORDER BY a.attempt_number DESC LIMIT 1) att ON TRUE";

pub async fn find_exam(
    state: &AppState,
    id: i64,
    student_id: Option<i64>,
) -> AppResult<Option<ExamResponse>> {
    Ok(
        sqlx::query_as::<_, ExamResponse>(sqlx::AssertSqlSafe(format!("{SELECT} WHERE e.id = $2")))
            .bind(student_id)
            .bind(id)
            .fetch_optional(&state.db)
            .await?,
    )
}

fn check_owner(principal: &Principal, exam: &ExamResponse) -> AppResult<()> {
    if !principal.is_admin() && exam.teacher_user_id != principal.id {
        return Err(AppError::forbidden(
            "You are not authorized to modify this exam",
        ));
    }
    Ok(())
}

async fn owned_exam(state: &AppState, principal: &Principal, id: i64) -> AppResult<ExamResponse> {
    let exam = find_exam(state, id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Exam not found: {id}")))?;
    check_owner(principal, &exam)?;
    Ok(exam)
}

async fn list(
    State(state): State<AppState>,
    principal: Principal,
) -> AppResult<Reply<Vec<ExamResponse>>> {
    let rows = if principal.is_admin() {
        sqlx::query_as::<_, ExamResponse>(sqlx::AssertSqlSafe(format!("{SELECT} ORDER BY e.id")))
            .bind(None::<i64>)
            .fetch_all(&state.db)
            .await?
    } else if principal.is_teacher() {
        let teacher_id = teacher_id_for_user(&state.db, principal.id)
            .await?
            .ok_or_else(|| AppError::bad_request("Teacher profile not found"))?;
        sqlx::query_as::<_, ExamResponse>(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE e.teacher_id = $2 ORDER BY e.id"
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
            Some(cid) => {
                sqlx::query_as::<_, ExamResponse>(sqlx::AssertSqlSafe(format!(
                    "{SELECT} WHERE e.classroom_id = $2 AND e.status = 'published' ORDER BY e.id"
                )))
                .bind(Some(student.id))
                .bind(cid)
                .fetch_all(&state.db)
                .await?
            }
        }
    };
    Ok(Reply::ok(rows, "Exams fetched successfully"))
}

async fn get_one(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<ExamResponse>> {
    let not_found = || AppError::bad_request(format!("Exam not found with id: {id}"));
    if principal.is_admin() || principal.is_teacher() {
        return Ok(Reply::ok(
            find_exam(&state, id, None).await?.ok_or_else(not_found)?,
            "Exam details",
        ));
    }
    let exam = find_exam(&state, id, None).await?.ok_or_else(not_found)?;
    let student = student_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| AppError::bad_request("Student profile not found"))?;
    if exam.status != "published" {
        return Err(AppError::forbidden("Exam is not published"));
    }
    if student.classroom_id != Some(exam.classroom_id) {
        return Err(AppError::forbidden("Exam is not scheduled for your class"));
    }
    let exam = find_exam(&state, id, Some(student.id))
        .await?
        .ok_or_else(not_found)?;
    Ok(Reply::ok(exam, "Exam details"))
}

/// Admins pick the owning teacher; teachers own the exams they create.
async fn resolve_owner_teacher(
    state: &AppState,
    teacher_id: Option<i64>,
    principal: &Principal,
) -> AppResult<i64> {
    if principal.is_admin()
        && let Some(tid) = teacher_id
    {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM teachers WHERE id = $1)")
                .bind(tid)
                .fetch_one(&state.db)
                .await?;
        if !exists {
            return Err(AppError::bad_request(format!("Teacher not found: {tid}")));
        }
        return Ok(tid);
    }
    teacher_id_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| {
            AppError::bad_request(if principal.is_admin() {
                "Choose the teacher who owns this exam"
            } else {
                "Teacher profile not found"
            })
        })
}

async fn check_refs(state: &AppState, dto: &ExamDto) -> AppResult<()> {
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

fn exam_date(dto: &ExamDto) -> Option<NaiveDate> {
    dto.exam_date.or_else(|| dto.start_at.map(|s| s.date()))
}

async fn create(
    State(state): State<AppState>,
    principal: Principal,
    ValidJson(dto): ValidJson<ExamDto>,
) -> AppResult<Reply<ExamResponse>> {
    principal.require(STAFF)?;
    let teacher_id = resolve_owner_teacher(&state, dto.teacher_id, &principal).await?;
    check_refs(&state, &dto).await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO examinations (teacher_id, subject_id, classroom_id, title, description, type, duration_minutes, \
         passing_score, start_at, end_at, exam_date, total_questions, shuffle_questions, shuffle_options, show_result, \
         allow_retry, status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 0, $12, $13, $14, $15, $16, $17, $17) RETURNING id",
    )
    .bind(teacher_id)
    .bind(dto.subject_id)
    .bind(dto.classroom_id)
    .bind(&dto.title)
    .bind(&dto.description)
    .bind(&dto.kind)
    .bind(dto.duration_minutes)
    .bind(dto.passing_score)
    .bind(dto.start_at)
    .bind(dto.end_at)
    .bind(exam_date(&dto))
    .bind(dto.shuffle_questions.unwrap_or(false))
    .bind(dto.shuffle_options.unwrap_or(false))
    .bind(dto.show_result.unwrap_or(false))
    .bind(dto.allow_retry.unwrap_or(false))
    .bind(&dto.status)
    .bind(now())
    .fetch_one(&state.db)
    .await?;
    let exam = find_exam(&state, id, None)
        .await?
        .ok_or_else(|| AppError::internal("exam vanished"))?;
    Ok(Reply::created(exam, "Exam created successfully"))
}

async fn update(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<ExamDto>,
) -> AppResult<Reply<ExamResponse>> {
    principal.require(STAFF)?;
    owned_exam(&state, &principal, id).await?;
    check_refs(&state, &dto).await?;
    sqlx::query(
        "UPDATE examinations SET subject_id = $1, classroom_id = $2, title = $3, description = $4, type = $5, \
         duration_minutes = $6, passing_score = $7, start_at = $8, end_at = $9, exam_date = $10, shuffle_questions = $11, \
         shuffle_options = $12, show_result = $13, allow_retry = $14, status = $15, updated_at = $16 WHERE id = $17",
    )
    .bind(dto.subject_id)
    .bind(dto.classroom_id)
    .bind(&dto.title)
    .bind(&dto.description)
    .bind(&dto.kind)
    .bind(dto.duration_minutes)
    .bind(dto.passing_score)
    .bind(dto.start_at)
    .bind(dto.end_at)
    .bind(exam_date(&dto))
    .bind(dto.shuffle_questions.unwrap_or(false))
    .bind(dto.shuffle_options.unwrap_or(false))
    .bind(dto.show_result.unwrap_or(false))
    .bind(dto.allow_retry.unwrap_or(false))
    .bind(&dto.status)
    .bind(now())
    .bind(id)
    .execute(&state.db)
    .await?;
    let exam = find_exam(&state, id, None)
        .await?
        .ok_or_else(|| AppError::internal("exam vanished"))?;
    Ok(Reply::ok(exam, "Exam updated successfully"))
}

async fn delete(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<()>> {
    principal.require(STAFF)?;
    owned_exam(&state, &principal, id).await?;
    sqlx::query("DELETE FROM examinations WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Reply::done("Exam deleted successfully"))
}

#[derive(Deserialize)]
struct StatusParam {
    status: Option<String>,
}

async fn update_status(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    Query(param): Query<StatusParam>,
) -> AppResult<Reply<ExamResponse>> {
    let status = match param.status.as_deref() {
        Some(s @ ("draft" | "published" | "closed")) => s.to_string(),
        Some(other) => return Err(AppError::bad_request(format!("Invalid status: {other}"))),
        None => {
            return Err(AppError::bad_request(
                "Required parameter 'status' is not present.",
            ));
        }
    };
    principal.require(STAFF)?;
    owned_exam(&state, &principal, id).await?;
    sqlx::query("UPDATE examinations SET status = $1, updated_at = $2 WHERE id = $3")
        .bind(&status)
        .bind(now())
        .bind(id)
        .execute(&state.db)
        .await?;
    let exam = find_exam(&state, id, None)
        .await?
        .ok_or_else(|| AppError::internal("exam vanished"))?;
    Ok(Reply::ok(exam, "Status updated"))
}

// ---------------------------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------------------------

/// Option texts from the JSONB column (numbers become strings).
pub fn options_list(value: &Option<Json<Value>>) -> Option<Vec<String>> {
    match value.as_ref().map(|j| &j.0) {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect(),
        ),
        Some(_) => None,
    }
}

#[derive(sqlx::FromRow, Clone)]
pub struct QuestionRow {
    pub id: i64,
    pub examination_id: i64,
    pub question_text: String,
    pub question_type: String,
    pub options: Option<Json<Value>>,
    pub correct_answer: Option<String>,
    pub audio_path: Option<String>,
    pub image_path: Option<String>,
    pub explanation: Option<String>,
    pub points: i32,
    pub difficulty: String,
}

pub const QUESTION_SELECT: &str = "SELECT id, examination_id, question_text, question_type, options, correct_answer, \
    audio_path, image_path, explanation, points, difficulty FROM questions";

pub async fn questions_of(state: &AppState, exam_id: i64) -> AppResult<Vec<QuestionRow>> {
    Ok(
        sqlx::query_as::<_, QuestionRow>(sqlx::AssertSqlSafe(format!(
            "{QUESTION_SELECT} WHERE examination_id = $1 ORDER BY id"
        )))
        .bind(exam_id)
        .fetch_all(&state.db)
        .await?,
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionResponse {
    pub id: i64,
    pub examination_id: i64,
    pub question_text: String,
    pub question_type: String,
    pub options: Option<Vec<String>>,
    pub audio_path: Option<String>,
    pub image_path: Option<String>,
    pub points: i32,
    pub difficulty: String,
    pub correct_answer: Option<String>,
    pub explanation: Option<String>,
    pub student_answer: Option<String>,
}

impl From<QuestionRow> for QuestionResponse {
    fn from(q: QuestionRow) -> Self {
        QuestionResponse {
            options: options_list(&q.options),
            id: q.id,
            examination_id: q.examination_id,
            question_text: q.question_text,
            question_type: q.question_type,
            audio_path: q.audio_path,
            image_path: q.image_path,
            points: q.points,
            difficulty: q.difficulty,
            correct_answer: q.correct_answer,
            explanation: q.explanation,
            student_answer: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDto {
    #[serde(default, deserialize_with = "de::opt_i64")]
    examination_id: Option<i64>,
    question_text: Option<String>,
    #[serde(default, deserialize_with = "question_type")]
    question_type: Option<String>,
    options: Option<Vec<String>>,
    #[serde(default, deserialize_with = "de::opt_string")]
    correct_answer: Option<String>,
    audio_path: Option<String>,
    image_path: Option<String>,
    explanation: Option<String>,
    #[serde(default = "some_1", deserialize_with = "de::opt_i32")]
    points: Option<i32>,
    #[serde(default = "some_medium", deserialize_with = "difficulty")]
    difficulty: Option<String>,
}

impl Validate for QuestionDto {
    fn validate(&self, v: &mut Validator) {
        v.not_null(
            "examinationId",
            &self.examination_id,
            "Examination ID is required",
        );
        v.not_blank(
            "questionText",
            &self.question_text,
            "Question text is required",
        );
        v.not_null(
            "questionType",
            &self.question_type,
            "Question type is required",
        );
        v.not_blank(
            "correctAnswer",
            &self.correct_answer,
            "Correct answer is required",
        );
    }
}

async fn find_question(state: &AppState, id: i64) -> AppResult<QuestionRow> {
    sqlx::query_as::<_, QuestionRow>(sqlx::AssertSqlSafe(format!(
        "{QUESTION_SELECT} WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::bad_request(format!("Question not found: {id}")))
}

async fn questions(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
) -> AppResult<Reply<Vec<QuestionResponse>>> {
    principal.require(STAFF)?;
    owned_exam(&state, &principal, id).await?;
    let rows = questions_of(&state, id)
        .await?
        .into_iter()
        .map(QuestionResponse::from)
        .collect();
    Ok(Reply::ok(rows, "Questions fetched successfully"))
}

async fn add_question(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    ValidJson(dto): ValidJson<QuestionDto>,
) -> AppResult<Reply<QuestionResponse>> {
    principal.require(STAFF)?;
    owned_exam(&state, &principal, id).await?;
    let mut tx = state.db.begin().await?;
    let now = now();
    let qid: i64 = sqlx::query_scalar(
        "INSERT INTO questions (examination_id, question_text, question_type, options, correct_answer, explanation, \
         audio_path, image_path, points, difficulty, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11) RETURNING id",
    )
    .bind(id)
    .bind(&dto.question_text)
    .bind(&dto.question_type)
    .bind(dto.options.as_ref().map(|o| Json(json!(o))))
    .bind(&dto.correct_answer)
    .bind(&dto.explanation)
    .bind(&dto.audio_path)
    .bind(&dto.image_path)
    .bind(dto.points.unwrap_or(1))
    .bind(dto.difficulty.clone().unwrap_or_else(|| "medium".into()))
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE examinations SET total_questions = total_questions + 1, updated_at = $1 WHERE id = $2")
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut response = QuestionResponse::from(find_question(&state, qid).await?);
    response.examination_id = id;
    Ok(Reply::created(response, "Question added"))
}

async fn update_question(
    State(state): State<AppState>,
    principal: Principal,
    Path((_id, question_id)): Path<(i64, i64)>,
    ValidJson(dto): ValidJson<QuestionDto>,
) -> AppResult<Reply<QuestionResponse>> {
    principal.require(STAFF)?;
    let question = find_question(&state, question_id).await?;
    owned_exam(&state, &principal, question.examination_id).await?;
    sqlx::query(
        "UPDATE questions SET question_text = $1, question_type = $2, options = $3, correct_answer = $4, explanation = $5, \
         audio_path = $6, image_path = $7, points = COALESCE($8, points), difficulty = COALESCE($9, difficulty), \
         updated_at = $10 WHERE id = $11",
    )
    .bind(&dto.question_text)
    .bind(&dto.question_type)
    .bind(dto.options.as_ref().map(|o| Json(json!(o))))
    .bind(&dto.correct_answer)
    .bind(&dto.explanation)
    .bind(&dto.audio_path)
    .bind(&dto.image_path)
    .bind(dto.points)
    .bind(&dto.difficulty)
    .bind(now())
    .bind(question_id)
    .execute(&state.db)
    .await?;
    Ok(Reply::ok(
        QuestionResponse::from(find_question(&state, question_id).await?),
        "Question updated",
    ))
}

async fn delete_question(
    State(state): State<AppState>,
    principal: Principal,
    Path((_id, question_id)): Path<(i64, i64)>,
) -> AppResult<Reply<()>> {
    principal.require(STAFF)?;
    let question = find_question(&state, question_id).await?;
    owned_exam(&state, &principal, question.examination_id).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM questions WHERE id = $1")
        .bind(question_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE examinations SET total_questions = GREATEST(0, total_questions - 1), updated_at = $1 WHERE id = $2")
        .bind(now())
        .bind(question.examination_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Reply::done("Question deleted"))
}

struct ImportedQuestion {
    text: String,
    kind: &'static str,
    options: Vec<String>,
    correct: String,
    points: i32,
    explanation: String,
}

async fn import_questions(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<i64>,
    form: Form,
) -> AppResult<Reply<Value>> {
    principal.require(STAFF)?;
    owned_exam(&state, &principal, id).await?;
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
        .map_err(|e| AppError::runtime(format!("Failed to read Excel questions: {e}")))?;
    let total_rows = sheet.last_row_num();
    if total_rows > 1000 {
        return Err(AppError::bad_request(format!(
            "Excel file contains too many rows ({total_rows}). Maximum limit is 1,000 questions per import."
        )));
    }
    // Columns: [Question Text, Question Type, Opt A..E, Correct Answer, Points, Explanation]
    let mut imported = Vec::new();
    for r in 1..=total_rows {
        if sheet.row_is_missing(r) {
            continue;
        }
        let cell = |c: u32| sheet.text(r, c).trim().to_string();
        let text = cell(0);
        if text.is_empty() {
            continue;
        }
        let kind = match cell(1).to_uppercase().as_str() {
            "ESSAY" => "essay",
            "TRUE_FALSE" => "true_false",
            _ => "multiple_choice",
        };
        let options = match kind {
            "multiple_choice" => (2..=6).map(cell).filter(|o| !o.is_empty()).collect(),
            "true_false" => vec!["Benar".to_string(), "Salah".to_string()],
            _ => Vec::new(),
        };
        let points_str = cell(8);
        let points = if points_str.is_empty() {
            1
        } else {
            points_str.parse::<i32>().unwrap_or(1)
        };
        imported.push(ImportedQuestion {
            text,
            kind,
            options,
            correct: cell(7),
            points,
            explanation: cell(9),
        });
    }
    if !imported.is_empty() {
        let now = now();
        let mut tx = state.db.begin().await?;
        for q in &imported {
            sqlx::query(
                "INSERT INTO questions (examination_id, question_text, question_type, options, correct_answer, explanation, \
                 points, difficulty, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, 'medium', $8, $8)",
            )
            .bind(id)
            .bind(&q.text)
            .bind(q.kind)
            .bind(Json(json!(q.options)))
            .bind(&q.correct)
            .bind(&q.explanation)
            .bind(q.points)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE examinations SET total_questions = total_questions + $1, updated_at = $2 WHERE id = $3")
            .bind(imported.len() as i32)
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    Ok(Reply::ok(
        json!({ "importedCount": imported.len() }),
        "Questions imported successfully",
    ))
}
