//! The exam runner: start or resume an attempt,
//! autosave answers, report violations, submit, grade essays, and the teacher's live monitor.
//!
//! Every change to an attempt locks its row (`SELECT … FOR UPDATE`), so a student's submit, the
//! background finalizer and another instance can never grade the same attempt twice. Live events
//! are sent only after the transaction commits.

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use chrono::{Duration, NaiveDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::common::de;
use crate::common::error::{AppError, AppResult};
use crate::common::lookup::{StudentRef, student_for_user};
use crate::common::response::Reply;
use crate::common::time::{format_local_datetime, now};
use crate::common::validation::{ValidJson, Validate, Validator};
use crate::modules::exams::crud::{
    ExamResponse, QUESTION_SELECT, QuestionResponse, QuestionRow, find_exam, options_list,
};
use crate::modules::exams::grader;
use crate::modules::exams::results;
use crate::modules::exams::seeded_shuffle::{SeededRandom, shuffle};
use crate::security::principal::{Principal, Role};
use crate::state::AppState;

pub const IN_PROGRESS: &str = "in_progress";
const NEEDS_GRADING: &str = "needs_grading";
const COMPLETED: &str = "completed";
const MAX_VIOLATIONS: i32 = 5;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/exams/{id}/start", post(start))
        .route(
            "/api/v1/exams/attempts/{attempt_id}/answer",
            post(save_answer),
        )
        .route(
            "/api/v1/exams/attempts/{attempt_id}/violation",
            post(report_violation),
        )
        .route("/api/v1/exams/attempts/{attempt_id}/submit", post(submit))
        .route(
            "/api/v1/exams/attempts/{attempt_id}/answers/{answer_id}/grade-essay",
            post(grade_essay),
        )
        .route("/api/v1/exams/{id}/monitor", get(monitor))
}

/// A live event to send once the transaction has committed.
pub struct Event {
    exam_id: i64,
    kind: &'static str,
    payload: Value,
}

pub async fn send_events(state: &AppState, events: Vec<Event>) {
    for e in events {
        state
            .broker
            .broadcast_exam_event(e.exam_id, e.kind, e.payload)
            .await;
    }
}

#[derive(sqlx::FromRow, Clone, Debug)]
pub struct AttemptRow {
    pub id: i64,
    pub examination_id: i64,
    pub student_id: i64,
    pub attempt_number: i32,
    pub score: Option<i32>,
    pub is_passed: Option<bool>,
    pub violations: i32,
    pub status: String,
    pub started_at: NaiveDateTime,
    pub finished_at: Option<NaiveDateTime>,
    pub student_name: String,
    pub student_email: String,
    pub student_user_id: i64,
}

const ATTEMPT_SELECT: &str = "SELECT a.id, a.examination_id, a.student_id, a.attempt_number, a.score, a.is_passed, \
    a.violations, a.status, a.started_at, a.finished_at, u.name AS student_name, u.email AS student_email, \
    u.id AS student_user_id FROM exam_attempts a JOIN students s ON s.id = a.student_id JOIN users u ON u.id = s.user_id";

/// Loads and locks an attempt for the rest of the transaction.
async fn lock_attempt(tx: &mut PgConnection, attempt_id: i64) -> sqlx::Result<Option<AttemptRow>> {
    sqlx::query_as::<_, AttemptRow>(sqlx::AssertSqlSafe(format!(
        "{ATTEMPT_SELECT} WHERE a.id = $1 FOR UPDATE OF a"
    )))
    .bind(attempt_id)
    .fetch_optional(&mut *tx)
    .await
}

/// The earlier of (start + duration) and the exam's end, minus now, never negative.
pub fn remaining_seconds(
    exam: &ExamResponse,
    started_at: NaiveDateTime,
    now: NaiveDateTime,
) -> i64 {
    let mut deadline = started_at + Duration::minutes(exam.duration_minutes as i64);
    if exam.end_at < deadline {
        deadline = exam.end_at;
    }
    let diff = deadline - now;
    // Whole seconds, rounded down; only positive values matter here.
    diff.num_seconds().max(0)
}

async fn load_exam(state: &AppState, exam_id: i64) -> AppResult<ExamResponse> {
    find_exam(state, exam_id, None)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Exam not found: {exam_id}")))
}

/// Grades a locked, in-progress attempt (submit, timeout or too many violations). Returns the
/// updated attempt; an attempt that is no longer in progress is returned unchanged.
pub async fn auto_finalize(
    state: &AppState,
    tx: &mut PgConnection,
    attempt: AttemptRow,
    exam: &ExamResponse,
    events: &mut Vec<Event>,
) -> AppResult<AttemptRow> {
    if attempt.status != IN_PROGRESS {
        return Ok(attempt);
    }
    let questions = sqlx::query_as::<_, QuestionRow>(sqlx::AssertSqlSafe(format!(
        "{QUESTION_SELECT} WHERE examination_id = $1 ORDER BY id"
    )))
    .bind(exam.id)
    .fetch_all(&mut *tx)
    .await?;
    let answers: Vec<(i64, i64, Option<String>)> =
        sqlx::query_as("SELECT id, question_id, answer_text FROM exam_answers WHERE exam_attempt_id = $1 ORDER BY id")
            .bind(attempt.id)
            .fetch_all(&mut *tx)
            .await?;
    let mut by_question: HashMap<i64, (i64, Option<String>)> = HashMap::new();
    for (id, question_id, text) in answers {
        by_question.entry(question_id).or_insert((id, text));
    }

    let mut possible: i64 = 0;
    let mut earned: i64 = 0;
    let mut needs_manual = false;
    for q in &questions {
        let points = q.points as i64;
        possible += points;
        let answer = by_question.get(&q.id);
        let text = answer
            .and_then(|(_, t)| t.as_deref())
            .filter(|t| !t.trim().is_empty());
        let (correct, earned_here): (Option<bool>, i32) = match text {
            // Unanswered: zero points and nothing left for the teacher to grade.
            None => (Some(false), 0),
            Some(text) if grader::is_auto_graded(&q.question_type, q.correct_answer.as_deref()) => {
                let ok =
                    grader::is_correct(&q.question_type, Some(text), q.correct_answer.as_deref());
                (Some(ok), if ok { q.points } else { 0 })
            }
            // Essays and short answers without a key wait for the teacher (correct = NULL).
            Some(_) => {
                needs_manual = true;
                (None, 0)
            }
        };
        earned += earned_here as i64;
        match answer {
            Some((answer_id, _)) => {
                sqlx::query(
                    "UPDATE exam_answers SET points_earned = $1, is_correct = $2 WHERE id = $3",
                )
                .bind(earned_here)
                .bind(correct)
                .bind(answer_id)
                .execute(&mut *tx)
                .await?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO exam_answers (exam_attempt_id, question_id, answer_text, points_earned, is_correct, answered_at) \
                     VALUES ($1, $2, NULL, 0, FALSE, $3)",
                )
                .bind(attempt.id)
                .bind(q.id)
                .bind(now())
                .execute(&mut *tx)
                .await?;
            }
        }
    }

    let score = grader::score_percent(earned, possible);
    let passed = score >= exam.passing_score;
    let status = if needs_manual {
        NEEDS_GRADING
    } else {
        COMPLETED
    };
    let finished_at = now();
    sqlx::query(
        "UPDATE exam_attempts SET score = $1, is_passed = $2, status = $3, finished_at = $4, version = version + 1, \
         updated_at = $4 WHERE id = $5",
    )
    .bind(score)
    .bind(passed)
    .bind(status)
    .bind(finished_at)
    .bind(attempt.id)
    .execute(&mut *tx)
    .await?;
    let updated = AttemptRow {
        score: Some(score),
        is_passed: Some(passed),
        status: status.to_string(),
        finished_at: Some(finished_at),
        ..attempt
    };
    if updated.status == COMPLETED {
        // Fully auto-graded: the result is final now. Essays wait for grade-essay.
        results::result_ready(state, tx, &updated).await?;
    }
    events.push(Event {
        exam_id: exam.id,
        kind: "EXAM_SUBMITTED",
        payload: json!({
            "attemptId": updated.id,
            "studentId": updated.student_id,
            "studentName": updated.student_name,
            "score": updated.score.unwrap_or(0),
            "status": updated.status,
        }),
    });
    Ok(updated)
}

/// Finalizes the attempt if it is still in progress and its deadline has passed (background job).
pub async fn finalize_if_expired(state: &AppState, attempt_id: i64) -> AppResult<bool> {
    let mut tx = state.db.begin().await?;
    let Some(attempt) = lock_attempt(&mut tx, attempt_id).await? else {
        return Ok(false);
    };
    if attempt.status != IN_PROGRESS {
        return Ok(false);
    }
    let exam = load_exam(state, attempt.examination_id).await?;
    if remaining_seconds(&exam, attempt.started_at, now()) > 0 {
        return Ok(false);
    }
    let mut events = Vec::new();
    auto_finalize(state, &mut tx, attempt, &exam, &mut events).await?;
    tx.commit().await?;
    send_events(state, events).await;
    tracing::info!("Auto-finalized expired exam attempt {attempt_id}");
    Ok(true)
}

async fn require_student(state: &AppState, principal: &Principal) -> AppResult<StudentRef> {
    student_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| AppError::bad_request("Student profile not found"))
}

/// Locks the attempt and checks it belongs to the signed-in student.
async fn validated_attempt(
    state: &AppState,
    tx: &mut PgConnection,
    attempt_id: i64,
    principal: &Principal,
) -> AppResult<AttemptRow> {
    let attempt = lock_attempt(tx, attempt_id)
        .await?
        .ok_or_else(|| AppError::bad_request(format!("Attempt not found: {attempt_id}")))?;
    let student = require_student(state, principal).await?;
    if attempt.student_id != student.id {
        return Err(AppError::forbidden("This attempt does not belong to you"));
    }
    Ok(attempt)
}

// ---------------------------------------------------------------------------------------------
// Start / resume
// ---------------------------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExamStartResponse {
    attempt_id: i64,
    exam_id: i64,
    exam_title: String,
    duration_minutes: i32,
    remaining_seconds: i64,
    started_at: NaiveDateTime,
    total_questions: usize,
    questions: Vec<QuestionResponse>,
}

fn is_unique_violation(error: &AppError) -> bool {
    matches!(error, AppError::Database(sqlx::Error::Database(db)) if db.code().as_deref() == Some("23505"))
}

async fn start(
    State(state): State<AppState>,
    principal: Principal,
    Path(exam_id): Path<i64>,
) -> AppResult<Reply<ExamStartResponse>> {
    principal.require(&[Role::Student])?;
    // Two "start" requests can race (double click, two tabs); the unique key on
    // (exam, student, attempt_number) rejects the second insert, and retrying once resumes the first.
    let response = match start_or_resume(&state, &principal, exam_id).await {
        Err(e) if is_unique_violation(&e) => start_or_resume(&state, &principal, exam_id).await?,
        other => other?,
    };
    Ok(Reply::ok(response, "Exam session started"))
}

async fn start_or_resume(
    state: &AppState,
    principal: &Principal,
    exam_id: i64,
) -> AppResult<ExamStartResponse> {
    let student = require_student(state, principal).await?;
    let exam = load_exam(state, exam_id).await?;
    if exam.status != "published" {
        return Err(AppError::conflict("Exam is not active or published"));
    }
    let now = now();
    if now < exam.start_at {
        return Err(AppError::conflict(format!(
            "Exam has not started yet. Starts at: {}",
            format_local_datetime(&exam.start_at)
        )));
    }
    if now > exam.end_at {
        return Err(AppError::conflict(format!(
            "Exam schedule has ended at: {}",
            format_local_datetime(&exam.end_at)
        )));
    }
    if student.classroom_id != Some(exam.classroom_id) {
        return Err(AppError::forbidden(
            "This exam is not assigned to your classroom",
        ));
    }

    let mut tx = state.db.begin().await?;
    let latest_id: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM exam_attempts WHERE examination_id = $1 AND student_id = $2 ORDER BY attempt_number DESC LIMIT 1",
    )
    .bind(exam_id)
    .bind(student.id)
    .fetch_optional(&mut *tx)
    .await?;
    let latest = match latest_id {
        Some(id) => lock_attempt(&mut tx, id).await?,
        None => None,
    };
    let attempt = match latest {
        None => create_attempt(&mut tx, exam_id, student.id, 1).await?,
        Some(a) if a.status != IN_PROGRESS => {
            if !exam.allow_retry {
                return Err(AppError::conflict(
                    "Exam already completed. Retries are not permitted.",
                ));
            }
            create_attempt(&mut tx, exam_id, student.id, a.attempt_number + 1).await?
        }
        Some(a) => a,
    };

    let remaining = remaining_seconds(&exam, attempt.started_at, now);
    if remaining <= 0 && attempt.status == IN_PROGRESS {
        // The finalized result is committed even though the request is rejected.
        let mut events = Vec::new();
        auto_finalize(state, &mut tx, attempt, &exam, &mut events).await?;
        tx.commit().await?;
        send_events(state, events).await;
        return Err(AppError::conflict("Exam duration has expired"));
    }

    let mut questions = sqlx::query_as::<_, QuestionRow>(sqlx::AssertSqlSafe(format!(
        "{QUESTION_SELECT} WHERE examination_id = $1 ORDER BY id"
    )))
    .bind(exam_id)
    .fetch_all(&mut *tx)
    .await?;
    if exam.shuffle_questions {
        shuffle(
            &mut questions,
            &mut SeededRandom::new(attempt.id.wrapping_mul(31)),
        );
    }
    let saved: Vec<(i64, Option<String>)> = sqlx::query_as(
        "SELECT question_id, answer_text FROM exam_answers WHERE exam_attempt_id = $1 ORDER BY id",
    )
    .bind(attempt.id)
    .fetch_all(&mut *tx)
    .await?;
    let mut answers: HashMap<i64, String> = HashMap::new();
    for (question_id, text) in saved {
        if let Some(text) = text {
            answers.entry(question_id).or_insert(text);
        }
    }
    let responses: Vec<QuestionResponse> = questions
        .into_iter()
        .map(|q| {
            let mut options = options_list(&q.options);
            if let (Some(opts), true) = (options.as_mut(), exam.shuffle_options) {
                shuffle(
                    opts,
                    &mut SeededRandom::new(attempt.id.wrapping_mul(17).wrapping_add(q.id)),
                );
            }
            QuestionResponse {
                id: q.id,
                examination_id: exam.id,
                question_text: q.question_text,
                question_type: q.question_type,
                options,
                audio_path: q.audio_path,
                image_path: q.image_path,
                points: q.points,
                difficulty: q.difficulty,
                // The answer key and explanation never reach the student.
                correct_answer: None,
                explanation: None,
                student_answer: answers.get(&q.id).cloned(),
            }
        })
        .collect();
    tx.commit().await?;

    state
        .broker
        .broadcast_exam_event(
            exam.id,
            "STUDENT_JOINED",
            json!({
                "attemptId": attempt.id,
                "studentId": student.id,
                "studentName": student.name,
                "status": attempt.status,
            }),
        )
        .await;

    Ok(ExamStartResponse {
        attempt_id: attempt.id,
        exam_id: exam.id,
        exam_title: exam.title.clone(),
        duration_minutes: exam.duration_minutes,
        remaining_seconds: remaining,
        started_at: attempt.started_at,
        total_questions: responses.len(),
        questions: responses,
    })
}

async fn create_attempt(
    tx: &mut PgConnection,
    exam_id: i64,
    student_id: i64,
    number: i32,
) -> AppResult<AttemptRow> {
    let now = now();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO exam_attempts (examination_id, student_id, attempt_number, status, violations, started_at, \
         created_at, updated_at, version) VALUES ($1, $2, $3, 'in_progress', 0, $4, $4, $4, 0) RETURNING id",
    )
    .bind(exam_id)
    .bind(student_id)
    .bind(number)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    lock_attempt(tx, id)
        .await?
        .ok_or_else(|| AppError::internal("attempt vanished"))
}

// ---------------------------------------------------------------------------------------------
// Answers, violations, submit
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmitAnswerRequest {
    #[serde(default, deserialize_with = "de::opt_i64")]
    question_id: Option<i64>,
    #[serde(default, deserialize_with = "de::opt_string")]
    answer_text: Option<String>,
}

impl Validate for SubmitAnswerRequest {
    fn validate(&self, v: &mut Validator) {
        v.not_null("questionId", &self.question_id, "Question ID is required");
    }
}

async fn save_answer(
    State(state): State<AppState>,
    principal: Principal,
    Path(attempt_id): Path<i64>,
    ValidJson(req): ValidJson<SubmitAnswerRequest>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Student])?;
    let mut tx = state.db.begin().await?;
    let attempt = validated_attempt(&state, &mut tx, attempt_id, &principal).await?;
    if attempt.status != IN_PROGRESS {
        return Err(AppError::conflict(format!(
            "Cannot save answer: attempt is {}",
            attempt.status
        )));
    }
    let exam = load_exam(&state, attempt.examination_id).await?;
    if remaining_seconds(&exam, attempt.started_at, now()) <= 0 {
        let mut events = Vec::new();
        auto_finalize(&state, &mut tx, attempt, &exam, &mut events).await?;
        tx.commit().await?;
        send_events(&state, events).await;
        return Err(AppError::conflict(
            "Exam duration has expired. Attempt automatically submitted.",
        ));
    }
    let question_id = req.question_id.unwrap_or_default();
    let question_exam: Option<i64> =
        sqlx::query_scalar("SELECT examination_id FROM questions WHERE id = $1")
            .bind(question_id)
            .fetch_optional(&mut *tx)
            .await?;
    match question_exam {
        None => return Err(AppError::bad_request("Question not found")),
        Some(eid) if eid != attempt.examination_id => {
            return Err(AppError::bad_request(
                "Question does not belong to this examination",
            ));
        }
        _ => {}
    }
    sqlx::query(
        "INSERT INTO exam_answers (exam_attempt_id, question_id, answer_text, points_earned, answered_at) \
         VALUES ($1, $2, $3, 0, $4) \
         ON CONFLICT (exam_attempt_id, question_id) DO UPDATE SET answer_text = EXCLUDED.answer_text, answered_at = EXCLUDED.answered_at",
    )
    .bind(attempt.id)
    .bind(question_id)
    .bind(&req.answer_text)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    let answered: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM exam_answers WHERE exam_attempt_id = $1")
            .bind(attempt.id)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    state
        .broker
        .broadcast_exam_event(
            attempt.examination_id,
            "ANSWER_SAVED",
            json!({ "attemptId": attempt.id, "studentId": attempt.student_id, "answeredCount": answered }),
        )
        .await;
    Ok(Reply::done("Answer saved"))
}

#[derive(Deserialize)]
struct ViolationReportRequest {
    reason: Option<String>,
}

impl Validate for ViolationReportRequest {
    fn validate(&self, v: &mut Validator) {
        v.not_blank("reason", &self.reason, "Violation reason is required");
    }
}

async fn report_violation(
    State(state): State<AppState>,
    principal: Principal,
    Path(attempt_id): Path<i64>,
    ValidJson(req): ValidJson<ViolationReportRequest>,
) -> AppResult<Reply<Value>> {
    principal.require(&[Role::Student])?;
    let mut tx = state.db.begin().await?;
    let attempt = validated_attempt(&state, &mut tx, attempt_id, &principal).await?;
    let violations = attempt.violations + 1;
    let reason = req.reason.unwrap_or_default();
    tracing::warn!(
        "Exam violation reported for student {} in attempt {attempt_id}: {reason} (Total violations: {violations})",
        principal.email
    );
    sqlx::query("UPDATE exam_attempts SET violations = $1, version = version + 1, updated_at = $2 WHERE id = $3")
        .bind(violations)
        .bind(now())
        .bind(attempt.id)
        .execute(&mut *tx)
        .await?;
    let mut events = vec![Event {
        exam_id: attempt.examination_id,
        kind: "VIOLATION_REPORTED",
        payload: json!({
            "attemptId": attempt.id,
            "studentId": attempt.student_id,
            "studentName": attempt.student_name,
            "reason": reason,
            "violations": violations,
        }),
    }];
    if violations >= MAX_VIOLATIONS && attempt.status == IN_PROGRESS {
        tracing::warn!("Exceeded max violations. Auto-submitting attempt {attempt_id}");
        let exam = load_exam(&state, attempt.examination_id).await?;
        let attempt = AttemptRow {
            violations,
            ..attempt
        };
        auto_finalize(&state, &mut tx, attempt, &exam, &mut events).await?;
    }
    tx.commit().await?;
    send_events(&state, events).await;
    Ok(Reply::ok(
        json!({ "violations": violations }),
        "Violation recorded",
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubmitResult {
    attempt_id: i64,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    score: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    passed: Option<bool>,
    result_hidden: bool,
}

async fn submit(
    State(state): State<AppState>,
    principal: Principal,
    Path(attempt_id): Path<i64>,
) -> AppResult<Reply<SubmitResult>> {
    principal.require(&[Role::Student])?;
    let mut tx = state.db.begin().await?;
    let attempt = validated_attempt(&state, &mut tx, attempt_id, &principal).await?;
    let exam = load_exam(&state, attempt.examination_id).await?;
    let mut events = Vec::new();
    let attempt = auto_finalize(&state, &mut tx, attempt, &exam, &mut events).await?;
    tx.commit().await?;
    send_events(&state, events).await;
    // The exam's "show result" setting decides whether the student sees the score now.
    let show: bool = sqlx::query_scalar("SELECT show_result FROM examinations WHERE id = $1")
        .bind(attempt.examination_id)
        .fetch_optional(&state.db)
        .await?
        .unwrap_or(false);
    let result = if show {
        SubmitResult {
            attempt_id: attempt.id,
            status: attempt.status,
            score: Some(attempt.score.unwrap_or(0)),
            passed: Some(attempt.is_passed.unwrap_or(false)),
            result_hidden: false,
        }
    } else {
        SubmitResult {
            attempt_id: attempt.id,
            status: attempt.status,
            score: None,
            passed: None,
            result_hidden: true,
        }
    };
    Ok(Reply::ok(result, "Exam submitted successfully"))
}

// ---------------------------------------------------------------------------------------------
// Teacher side: essay grading and the live monitor
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EssayGradingDto {
    #[serde(default, deserialize_with = "de::opt_i32")]
    points_earned: Option<i32>,
    feedback: Option<String>,
}

impl Validate for EssayGradingDto {
    fn validate(&self, v: &mut Validator) {
        v.not_null(
            "pointsEarned",
            &self.points_earned,
            "Points earned is required",
        );
    }
}

fn check_exam_access(principal: &Principal, exam: &ExamResponse) -> AppResult<()> {
    if !principal.is_admin() && exam.teacher_user_id != principal.id {
        return Err(AppError::forbidden("You are not authorized for this exam"));
    }
    Ok(())
}

async fn grade_essay(
    State(state): State<AppState>,
    principal: Principal,
    Path((attempt_id, answer_id)): Path<(i64, i64)>,
    ValidJson(dto): ValidJson<EssayGradingDto>,
) -> AppResult<Reply<()>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    let mut tx = state.db.begin().await?;
    let attempt = lock_attempt(&mut tx, attempt_id)
        .await?
        .ok_or_else(|| AppError::bad_request("Attempt not found"))?;
    let exam = load_exam(&state, attempt.examination_id).await?;
    check_exam_access(&principal, &exam)?;
    let answer: Option<(i64, i64)> =
        sqlx::query_as("SELECT exam_attempt_id, question_id FROM exam_answers WHERE id = $1")
            .bind(answer_id)
            .fetch_optional(&mut *tx)
            .await?;
    let (answer_attempt, question_id) =
        answer.ok_or_else(|| AppError::bad_request("Answer not found"))?;
    if answer_attempt != attempt.id {
        return Err(AppError::bad_request(
            "Answer does not belong to this attempt",
        ));
    }
    if attempt.status == IN_PROGRESS {
        return Err(AppError::conflict("The attempt is still in progress"));
    }
    let (question_type, correct_answer, points): (String, Option<String>, i32) =
        sqlx::query_as("SELECT question_type, correct_answer, points FROM questions WHERE id = $1")
            .bind(question_id)
            .fetch_one(&mut *tx)
            .await?;
    if grader::is_auto_graded(&question_type, correct_answer.as_deref()) {
        return Err(AppError::bad_request(
            "Only essays and short answers without an answer key can be graded manually",
        ));
    }
    let earned = dto.points_earned.unwrap_or_default();
    if earned < 0 || earned > points {
        return Err(AppError::bad_request(format!(
            "Points must be between 0 and {points}"
        )));
    }
    sqlx::query(
        "UPDATE exam_answers SET points_earned = $1, feedback = $2, is_correct = $3 WHERE id = $4",
    )
    .bind(earned)
    .bind(&dto.feedback)
    .bind(earned > 0)
    .bind(answer_id)
    .execute(&mut *tx)
    .await?;
    let possible: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(points), 0)::bigint FROM questions WHERE examination_id = $1",
    )
    .bind(attempt.examination_id)
    .fetch_one(&mut *tx)
    .await?;
    let (total_earned, pending): (i64, bool) = sqlx::query_as(
        "SELECT COALESCE(SUM(points_earned), 0)::bigint, COALESCE(BOOL_OR(is_correct IS NULL), FALSE) \
         FROM exam_answers WHERE exam_attempt_id = $1",
    )
    .bind(attempt.id)
    .fetch_one(&mut *tx)
    .await?;
    // The attempt is complete only once every manually graded answer has a grade.
    let previous = attempt.status.clone();
    let score = grader::score_percent(total_earned, possible);
    let passed = score >= exam.passing_score;
    let status = if pending { NEEDS_GRADING } else { COMPLETED };
    sqlx::query("UPDATE exam_attempts SET score = $1, is_passed = $2, status = $3, version = version + 1, updated_at = $4 WHERE id = $5")
        .bind(score)
        .bind(passed)
        .bind(status)
        .bind(now())
        .bind(attempt.id)
        .execute(&mut *tx)
        .await?;
    // Announce the result once, when the last pending answer is graded (not on later re-grades).
    if previous != COMPLETED && status == COMPLETED {
        let updated = AttemptRow {
            score: Some(score),
            is_passed: Some(passed),
            status: status.to_string(),
            ..attempt
        };
        results::result_ready(&state, &mut tx, &updated).await?;
    }
    tx.commit().await?;
    Ok(Reply::done("Essay answer graded successfully"))
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct MonitorRow {
    attempt_id: i64,
    student_id: i64,
    student_name: String,
    nis: String,
    status: String,
    score: Option<i32>,
    passed: Option<bool>,
    violations: i32,
    answered_count: i32,
    total_questions: i32,
    started_at: NaiveDateTime,
    finished_at: Option<NaiveDateTime>,
}

async fn monitor(
    State(state): State<AppState>,
    principal: Principal,
    Path(exam_id): Path<i64>,
) -> AppResult<Reply<Vec<MonitorRow>>> {
    principal.require(&[Role::Admin, Role::Teacher])?;
    let exam = load_exam(&state, exam_id).await?;
    check_exam_access(&principal, &exam)?;
    let rows = sqlx::query_as::<_, MonitorRow>(
        "SELECT a.id AS attempt_id, a.student_id, u.name AS student_name, s.nis, a.status, a.score, a.is_passed AS passed, \
         a.violations, (SELECT COUNT(*) FROM exam_answers ans WHERE ans.exam_attempt_id = a.id)::int AS answered_count, \
         e.total_questions, a.started_at, a.finished_at \
         FROM exam_attempts a JOIN students s ON s.id = a.student_id JOIN users u ON u.id = s.user_id \
         JOIN examinations e ON e.id = a.examination_id WHERE a.examination_id = $1 ORDER BY a.id",
    )
    .bind(exam_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Reply::ok(rows, "Exam monitor data fetched"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn exam(duration: i32, end: NaiveDateTime) -> ExamResponse {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(8, 0, 0)
            .unwrap();
        ExamResponse {
            id: 1,
            teacher_id: 1,
            teacher_name: String::new(),
            subject_id: 1,
            subject_name: String::new(),
            classroom_id: 1,
            classroom_name: String::new(),
            title: String::new(),
            description: None,
            kind: "quiz".into(),
            duration_minutes: duration,
            passing_score: 75,
            start_at: start,
            end_at: end,
            exam_date: None,
            total_questions: 0,
            shuffle_questions: false,
            shuffle_options: false,
            show_result: true,
            allow_retry: false,
            status: "published".into(),
            created_at: start,
            student_attempt_status: None,
            student_score: None,
            student_passed: None,
            current_attempt_id: None,
            teacher_user_id: 1,
        }
    }

    #[test]
    fn remaining_time_stops_at_the_exam_end() {
        let day = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let started = day.and_hms_opt(9, 0, 0).unwrap();
        let now = day.and_hms_milli_opt(9, 10, 0, 500).unwrap();
        // 60 minutes from 09:00, but the exam closes at 09:30.
        assert_eq!(
            remaining_seconds(&exam(60, day.and_hms_opt(9, 30, 0).unwrap()), started, now),
            19 * 60 + 59
        );
        assert_eq!(
            remaining_seconds(&exam(20, day.and_hms_opt(12, 0, 0).unwrap()), started, now),
            9 * 60 + 59
        );
        assert_eq!(
            remaining_seconds(&exam(5, day.and_hms_opt(12, 0, 0).unwrap()), started, now),
            0
        );
    }
}
