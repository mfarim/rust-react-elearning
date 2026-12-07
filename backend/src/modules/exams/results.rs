//! "Exam result ready" events in the transactional outbox written in the same
//! transaction as the grade so a committed result always has its event.

use serde_json::json;
use sqlx::PgConnection;

use crate::common::time::format_local_datetime;
use crate::modules::exams::runner::AttemptRow;
use crate::state::AppState;

pub const RESULT_READY: &str = "exam.result_ready";

#[derive(sqlx::FromRow)]
struct ExamForEvent {
    title: String,
    show_result: bool,
    passing_score: i32,
}

pub async fn result_ready(
    state: &AppState,
    tx: &mut PgConnection,
    attempt: &AttemptRow,
) -> sqlx::Result<()> {
    if !state.config.notify_exam_results {
        return Ok(());
    }
    let exam: ExamForEvent =
        sqlx::query_as("SELECT title, show_result, passing_score FROM examinations WHERE id = $1")
            .bind(attempt.examination_id)
            .fetch_one(&mut *tx)
            .await?;
    let mut payload = json!({
        "attemptId": attempt.id,
        "examId": attempt.examination_id,
        "examTitle": exam.title,
        "studentName": attempt.student_name,
        "studentEmail": attempt.student_email,
        "showScore": exam.show_result,
    });
    if exam.show_result {
        payload["score"] = json!(attempt.score);
        payload["passed"] = json!(attempt.is_passed);
        payload["passingScore"] = json!(exam.passing_score);
    }
    payload["finishedAt"] = json!(attempt.finished_at.as_ref().map(format_local_datetime));
    sqlx::query(
        "INSERT INTO outbox_events (event_type, aggregate_id, payload) VALUES ($1, $2, $3) \
         ON CONFLICT (event_type, aggregate_id) DO NOTHING",
    )
    .bind(RESULT_READY)
    .bind(attempt.id)
    .bind(payload.to_string())
    .execute(&mut *tx)
    .await?;
    Ok(())
}
