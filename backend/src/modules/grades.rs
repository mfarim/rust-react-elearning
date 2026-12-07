//! `GET /api/v1/student/grades`: the student's report card.

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use serde::Serialize;

use crate::common::error::{AppError, AppResult};
use crate::common::lookup::student_for_user;
use crate::common::response::Reply;
use crate::security::principal::{Principal, Role};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/student/grades", get(report))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubjectGradeItem {
    subject_id: i64,
    subject_name: String,
    subject_code: String,
    credits: i32,
    avg_exam_score: i32,
    total_exams: i32,
    passed_exams: i32,
    avg_assignment_score: i32,
    total_assignments: i32,
    overall_score: i32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GradeReportResponse {
    student_id: i64,
    student_name: String,
    nis: String,
    classroom_name: String,
    overall_gpa: i32,
    total_completed_exams: i32,
    total_passed_exams: i32,
    subjects: Vec<SubjectGradeItem>,
}

/// Rounds to the nearest integer, halves up.
fn round_half_up(value: f64) -> i32 {
    (value + 0.5).floor() as i32
}

fn average(values: &[i32]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().map(|v| *v as f64).sum::<f64>() / values.len() as f64
    }
}

async fn report(
    State(state): State<AppState>,
    principal: Principal,
) -> AppResult<Reply<GradeReportResponse>> {
    principal.require(&[Role::Student, Role::Admin])?;
    let student = student_for_user(&state.db, principal.id)
        .await?
        .ok_or_else(|| AppError::bad_request("Student profile not found"))?;
    let subjects: Vec<(i64, String, String, i32)> =
        sqlx::query_as("SELECT id, name, code, credits FROM subjects ORDER BY id")
            .fetch_all(&state.db)
            .await?;
    // Exams that do not show results are left out, or their scores would leak through the averages.
    let attempts: Vec<(i64, Option<i32>, Option<bool>)> = sqlx::query_as(
        "SELECT e.subject_id, a.score, a.is_passed FROM exam_attempts a JOIN examinations e ON e.id = a.examination_id \
         WHERE a.student_id = $1 AND a.status = 'completed' AND e.show_result = TRUE ORDER BY a.id",
    )
    .bind(student.id)
    .fetch_all(&state.db)
    .await?;
    let submissions: Vec<(i64, i32)> = sqlx::query_as(
        "SELECT a.subject_id, sub.score FROM assignment_submissions sub JOIN assignments a ON a.id = sub.assignment_id \
         WHERE sub.student_id = $1 AND sub.score IS NOT NULL ORDER BY sub.id",
    )
    .bind(student.id)
    .fetch_all(&state.db)
    .await?;

    let mut items = Vec::new();
    let mut total_overall = 0;
    let mut active_subjects = 0;
    for (subject_id, name, code, credits) in subjects {
        let exam_scores: Vec<i32> = attempts
            .iter()
            .filter(|a| a.0 == subject_id)
            .map(|a| a.1.unwrap_or(0))
            .collect();
        let passed = attempts
            .iter()
            .filter(|a| a.0 == subject_id && a.2 == Some(true))
            .count() as i32;
        let assignment_scores: Vec<i32> = submissions
            .iter()
            .filter(|s| s.0 == subject_id)
            .map(|s| s.1)
            .collect();
        let avg_exam = round_half_up(average(&exam_scores));
        let avg_assign = round_half_up(average(&assignment_scores));
        let (total_exams, total_assign) =
            (exam_scores.len() as i32, assignment_scores.len() as i32);
        let overall = match (total_exams > 0, total_assign > 0) {
            (true, true) => (avg_exam + avg_assign) / 2,
            (true, false) => avg_exam,
            (false, true) => avg_assign,
            _ => 0,
        };
        if overall > 0 {
            total_overall += overall;
            active_subjects += 1;
        }
        items.push(SubjectGradeItem {
            subject_id,
            subject_name: name,
            subject_code: code,
            credits,
            avg_exam_score: avg_exam,
            total_exams,
            passed_exams: passed,
            avg_assignment_score: avg_assign,
            total_assignments: total_assign,
            overall_score: overall,
        });
    }
    let report = GradeReportResponse {
        student_id: student.id,
        student_name: student.name.clone(),
        nis: student.nis.clone(),
        classroom_name: student.classroom_name.clone().unwrap_or_else(|| "-".into()),
        overall_gpa: if active_subjects > 0 {
            total_overall / active_subjects
        } else {
            0
        },
        total_completed_exams: attempts.len() as i32,
        total_passed_exams: attempts.iter().filter(|a| a.2 == Some(true)).count() as i32,
        subjects: items,
    };
    Ok(Reply::ok(report, "Grade report fetched"))
}

#[cfg(test)]
mod tests {
    use super::round_half_up;

    #[test]
    fn rounds_halves_up() {
        assert_eq!(round_half_up(82.5), 83);
        assert_eq!(round_half_up(82.49), 82);
        assert_eq!(round_half_up(0.0), 0);
    }
}
