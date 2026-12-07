//! Computer-based tests: exam setup, the runner, grading, hidden results, retries, expiry,
//! the background finalizer, the outbox and the question import.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a panic is a failed test"
)]

mod common;

use axum::http::StatusCode;
use chrono::{Duration, Local};
use common::*;
use rust_elearning_backend::modules::exams::seeded_shuffle::{SeededRandom, shuffle};
use rust_xlsxwriter::Workbook;
use serde_json::{Value, json};

fn at(minutes_from_now: i64) -> String {
    (Local::now().naive_local() + Duration::minutes(minutes_from_now))
        .format("%Y-%m-%dT%H:%M")
        .to_string()
}

async fn exam(app: &TestApp, s: &School, extra: Value) -> i64 {
    let mut body = json!({
        "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Ulangan Harian 1",
        "durationMinutes": 60, "passingScore": 70, "startAt": at(-10), "endAt": at(120), "status": "published", "showResult": true
    });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let created = app.post("/api/v1/exams", &s.teacher, body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    created.data()["id"].as_i64().unwrap()
}

async fn question(app: &TestApp, s: &School, exam_id: i64, body: Value) -> i64 {
    let mut body = body;
    body["examinationId"] = json!(exam_id);
    let added = app
        .post(
            &format!("/api/v1/exams/{exam_id}/questions"),
            &s.teacher,
            body,
        )
        .await;
    assert_eq!(added.status, StatusCode::CREATED, "{:?}", added.body);
    added.data()["id"].as_i64().unwrap()
}

#[tokio::test]
async fn exam_validation_and_ownership() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let bad = app
        .post("/api/v1/exams", &s.teacher, json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "X", "startAt": at(60), "endAt": at(0) }))
        .await;
    assert_eq!(
        bad.data()["endAfterStart"],
        "End time must be after start time"
    );
    let tight = app
        .post(
            "/api/v1/exams",
            &s.teacher,
            json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "X", "startAt": at(0), "endAt": at(30), "durationMinutes": 45 }),
        )
        .await;
    assert_eq!(
        tight.data()["durationWithinWindow"],
        "Duration does not fit between start time and end time"
    );
    let passing = app
        .post(
            "/api/v1/exams",
            &s.teacher,
            json!({ "passingScore": 101, "durationMinutes": 0 }),
        )
        .await;
    assert_eq!(
        passing.data()["passingScore"],
        "Passing score must be between 0 and 100"
    );
    assert_eq!(
        passing.data()["durationMinutes"],
        "Duration must be at least 1 minute"
    );
    assert_eq!(passing.data()["startAt"], "Start time is required");

    // Admins must pick the owning teacher.
    let admin_body = json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Admin", "startAt": at(0), "endAt": at(90) });
    let no_owner = app
        .post("/api/v1/exams", &s.admin, admin_body.clone())
        .await;
    assert_eq!(no_owner.message(), "Choose the teacher who owns this exam");
    let mut with_owner = admin_body;
    with_owner["teacherId"] = json!(s.teacher_id);
    let created = app.post("/api/v1/exams", &s.admin, with_owner).await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.data()["teacherName"], "Bu Sari");
    assert_eq!(created.data()["type"], "quiz");
    assert_eq!(created.data()["status"], "draft");
    assert_eq!(created.data()["passingScore"], 75);
    let id = created.data()["id"].as_i64().unwrap();

    let foreign = app
        .call(
            "PATCH",
            &format!("/api/v1/exams/{id}/status?status=published"),
            Some(&s.other_teacher),
            None,
        )
        .await;
    assert_eq!(
        foreign.message(),
        "You are not authorized to modify this exam"
    );
    let published = app
        .call(
            "PATCH",
            &format!("/api/v1/exams/{id}/status?status=published"),
            Some(&s.teacher),
            None,
        )
        .await;
    assert_eq!(published.message(), "Status updated");
    assert_eq!(published.data()["status"], "published");
    assert_eq!(
        app.get("/api/v1/exams", &s.other_teacher)
            .await
            .data()
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        app.get(&format!("/api/v1/exams/{id}"), &s.other_student)
            .await
            .message(),
        "Exam is not scheduled for your class"
    );

    let q = app
        .post(
            &format!("/api/v1/exams/{id}/questions"),
            &s.teacher,
            json!({ "questionText": "1+1?", "questionType": "essay" }),
        )
        .await;
    assert_eq!(q.data()["examinationId"], "Examination ID is required");
    assert_eq!(q.data()["correctAnswer"], "Correct answer is required");
}

#[tokio::test]
async fn full_exam_with_essay_grading() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let id = exam(&app, &s, json!({})).await;
    let mc = question(&app, &s, id, json!({ "questionText": "2+2?", "questionType": "multiple_choice", "options": ["3", "4", "5"], "correctAnswer": "4", "points": 2 })).await;
    let tf = question(&app, &s, id, json!({ "questionText": "Bumi bulat", "questionType": "true_false", "options": ["Benar", "Salah"], "correctAnswer": "Benar" })).await;
    let short = question(&app, &s, id, json!({ "questionText": "Ibu kota?", "questionType": "short_answer", "correctAnswer": "Jakarta|DKI Jakarta" })).await;
    let essay = question(&app, &s, id, json!({ "questionText": "Jelaskan", "questionType": "essay", "correctAnswer": "-", "points": 3 })).await;
    let skipped = question(&app, &s, id, json!({ "questionText": "Lewati", "questionType": "multiple_choice", "options": ["a", "b"], "correctAnswer": "a" })).await;

    let teacher_view = app
        .get(&format!("/api/v1/exams/{id}/questions"), &s.teacher)
        .await;
    assert_eq!(teacher_view.data()[0]["correctAnswer"], "4");
    assert_eq!(teacher_view.data()[0]["studentAnswer"], json!(null));
    assert_eq!(
        app.get(&format!("/api/v1/exams/{id}"), &s.teacher)
            .await
            .data()["totalQuestions"],
        5
    );
    assert_eq!(
        app.get(&format!("/api/v1/exams/{id}/questions"), &s.student)
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    let started = app
        .post(&format!("/api/v1/exams/{id}/start"), &s.student, json!({}))
        .await;
    assert_eq!(started.status, StatusCode::OK, "{:?}", started.body);
    assert_eq!(started.message(), "Exam session started");
    let attempt = started.data()["attemptId"].as_i64().unwrap();
    assert_eq!(started.data()["totalQuestions"], 5);
    let remaining = started.data()["remainingSeconds"].as_i64().unwrap();
    assert!(remaining > 59 * 60 && remaining <= 3600, "{remaining}");
    for q in started.data()["questions"].as_array().unwrap() {
        assert_eq!(
            q["correctAnswer"],
            json!(null),
            "the answer key never reaches the student"
        );
        assert_eq!(q["explanation"], json!(null));
    }
    assert_eq!(
        app.post(
            &format!("/api/v1/exams/{id}/start"),
            &s.other_student,
            json!({})
        )
        .await
        .message(),
        "This exam is not assigned to your classroom"
    );

    for (qid, answer) in [
        (mc, "4"),
        (tf, "benar"),
        (short, "  dki   jakarta. "),
        (essay, "Karena ..."),
    ] {
        let saved = app
            .post(
                &format!("/api/v1/exams/attempts/{attempt}/answer"),
                &s.student,
                json!({ "questionId": qid, "answerText": answer }),
            )
            .await;
        assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
        assert_eq!(saved.message(), "Answer saved");
    }
    let foreign_q = app
        .post(
            &format!("/api/v1/exams/attempts/{attempt}/answer"),
            &s.student,
            json!({ "questionId": 99999 }),
        )
        .await;
    assert_eq!(foreign_q.message(), "Question not found");
    let not_mine = app
        .post(
            &format!("/api/v1/exams/attempts/{attempt}/answer"),
            &s.other_student,
            json!({ "questionId": mc, "answerText": "3" }),
        )
        .await;
    assert_eq!(not_mine.message(), "This attempt does not belong to you");

    // Resuming returns the saved answers.
    let resumed = app
        .post(&format!("/api/v1/exams/{id}/start"), &s.student, json!({}))
        .await;
    assert_eq!(resumed.data()["attemptId"], attempt);
    let mc_resumed = resumed.data()["questions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["id"] == mc)
        .unwrap()
        .clone();
    assert_eq!(mc_resumed["studentAnswer"], "4");

    let submitted = app
        .post(
            &format!("/api/v1/exams/attempts/{attempt}/submit"),
            &s.student,
            json!({}),
        )
        .await;
    assert_eq!(submitted.message(), "Exam submitted successfully");
    assert_eq!(submitted.data()["status"], "needs_grading");
    // 2 + 1 + 1 of 2 + 1 + 1 + 3 + 1 points = 4 / 8 = 50 until the essay is graded.
    assert_eq!(submitted.data()["score"], 50);
    assert_eq!(submitted.data()["passed"], false);
    assert_eq!(submitted.data()["resultHidden"], false);
    let again = app
        .post(
            &format!("/api/v1/exams/attempts/{attempt}/answer"),
            &s.student,
            json!({ "questionId": mc, "answerText": "3" }),
        )
        .await;
    assert_eq!(
        (again.status, again.message()),
        (
            StatusCode::CONFLICT,
            "Cannot save answer: attempt is needs_grading"
        )
    );
    let retry = app
        .post(&format!("/api/v1/exams/{id}/start"), &s.student, json!({}))
        .await;
    assert_eq!(
        retry.message(),
        "Exam already completed. Retries are not permitted."
    );

    let monitor = app
        .get(&format!("/api/v1/exams/{id}/monitor"), &s.teacher)
        .await;
    assert_eq!(monitor.message(), "Exam monitor data fetched");
    assert_eq!(
        monitor.data()[0]["answeredCount"],
        5,
        "unanswered questions get an answer row on submit"
    );
    assert_eq!(monitor.data()[0]["status"], "needs_grading");
    assert_eq!(monitor.data()[0]["totalQuestions"], 5);
    assert_eq!(
        app.get(&format!("/api/v1/exams/{id}/monitor"), &s.other_teacher)
            .await
            .message(),
        "You are not authorized for this exam"
    );

    let essay_answer: i64 = sqlx::query_scalar(
        "SELECT id FROM exam_answers WHERE exam_attempt_id = $1 AND question_id = $2",
    )
    .bind(attempt)
    .bind(essay)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let mc_answer: i64 = sqlx::query_scalar(
        "SELECT id FROM exam_answers WHERE exam_attempt_id = $1 AND question_id = $2",
    )
    .bind(attempt)
    .bind(mc)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let grade_url =
        |answer: i64| format!("/api/v1/exams/attempts/{attempt}/answers/{answer}/grade-essay");
    assert_eq!(
        app.post(
            &grade_url(essay_answer),
            &s.teacher,
            json!({ "pointsEarned": 4 })
        )
        .await
        .message(),
        "Points must be between 0 and 3"
    );
    assert_eq!(
        app.post(
            &grade_url(mc_answer),
            &s.teacher,
            json!({ "pointsEarned": 1 })
        )
        .await
        .message(),
        "Only essays and short answers without an answer key can be graded manually"
    );
    assert_eq!(
        app.post(&grade_url(essay_answer), &s.teacher, json!({}))
            .await
            .data()["pointsEarned"],
        "Points earned is required"
    );
    let graded = app
        .post(
            &grade_url(essay_answer),
            &s.teacher,
            json!({ "pointsEarned": 3, "feedback": "Lengkap" }),
        )
        .await;
    assert_eq!(graded.message(), "Essay answer graded successfully");

    let student_exam = app.get(&format!("/api/v1/exams/{id}"), &s.student).await;
    assert_eq!(student_exam.data()["studentAttemptStatus"], "completed");
    assert_eq!(student_exam.data()["studentScore"], 87, "7 of 8 points");
    assert_eq!(student_exam.data()["studentPassed"], true);
    assert_eq!(student_exam.data()["currentAttemptId"], attempt);
    let _ = skipped;

    let report = app.get("/api/v1/student/grades", &s.student).await;
    assert_eq!(report.data()["totalCompletedExams"], 1);
    assert_eq!(report.data()["totalPassedExams"], 1);
    assert_eq!(report.data()["subjects"][0]["avgExamScore"], 87);
}

#[tokio::test]
async fn hidden_results_retries_and_shuffling() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let id = exam(&app, &s, json!({ "showResult": false, "allowRetry": true, "shuffleQuestions": true, "shuffleOptions": true })).await;
    let mut ids = Vec::new();
    for i in 0..6 {
        ids.push(
            question(
                &app,
                &s,
                id,
                json!({ "questionText": format!("Soal {i}"), "questionType": "multiple_choice",
            "options": ["A", "B", "C", "D", "E"], "correctAnswer": "A" }),
            )
            .await,
        );
    }
    let started = app
        .post(&format!("/api/v1/exams/{id}/start"), &s.student, json!({}))
        .await;
    let attempt = started.data()["attemptId"].as_i64().unwrap();
    let order: Vec<i64> = started.data()["questions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q["id"].as_i64().unwrap())
        .collect();
    // Questions are shuffled with the attempt id as seed (attemptId * 31), options with attemptId * 17 + questionId.
    let mut expected = ids.clone();
    shuffle(&mut expected, &mut SeededRandom::new(attempt * 31));
    assert_eq!(order, expected);
    let first = &started.data()["questions"][0];
    let mut options = vec!["A", "B", "C", "D", "E"];
    shuffle(
        &mut options,
        &mut SeededRandom::new(attempt * 17 + first["id"].as_i64().unwrap()),
    );
    assert_eq!(first["options"], json!(options));

    let submitted = app
        .post(
            &format!("/api/v1/exams/attempts/{attempt}/submit"),
            &s.student,
            json!({}),
        )
        .await;
    assert_eq!(
        submitted.data(),
        &json!({ "attemptId": attempt, "status": "completed", "resultHidden": true })
    );
    let listed = app.get("/api/v1/exams", &s.student).await;
    assert_eq!(listed.data()[0]["studentScore"], json!(null));
    assert_eq!(listed.data()[0]["studentPassed"], json!(null));
    assert_eq!(listed.data()[0]["studentAttemptStatus"], "completed");
    assert_eq!(
        app.get("/api/v1/student/grades", &s.student).await.data()["totalCompletedExams"],
        0
    );

    let second = app
        .post(&format!("/api/v1/exams/{id}/start"), &s.student, json!({}))
        .await;
    assert_ne!(
        second.data()["attemptId"],
        attempt,
        "retries create a new attempt"
    );
    let number: i32 = sqlx::query_scalar("SELECT attempt_number FROM exam_attempts WHERE id = $1")
        .bind(second.data()["attemptId"].as_i64().unwrap())
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(number, 2);
}

#[tokio::test]
async fn schedule_violations_and_expiry() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let later = exam(
        &app,
        &s,
        json!({ "startAt": "2099-01-01T08:00", "endAt": "2099-01-01T10:00" }),
    )
    .await;
    let not_yet = app
        .post(
            &format!("/api/v1/exams/{later}/start"),
            &s.student,
            json!({}),
        )
        .await;
    assert_eq!(
        (not_yet.status, not_yet.message()),
        (
            StatusCode::CONFLICT,
            "Exam has not started yet. Starts at: 2099-01-01T08:00"
        )
    );
    let draft = exam(&app, &s, json!({ "status": "draft" })).await;
    assert_eq!(
        app.post(
            &format!("/api/v1/exams/{draft}/start"),
            &s.student,
            json!({})
        )
        .await
        .message(),
        "Exam is not active or published"
    );

    // Five violations submit the attempt.
    let id = exam(&app, &s, json!({})).await;
    let q = question(&app, &s, id, json!({ "questionText": "1?", "questionType": "multiple_choice", "options": ["1", "2"], "correctAnswer": "1" })).await;
    let attempt = app
        .post(&format!("/api/v1/exams/{id}/start"), &s.student, json!({}))
        .await
        .data()["attemptId"]
        .as_i64()
        .unwrap();
    app.post(
        &format!("/api/v1/exams/attempts/{attempt}/answer"),
        &s.student,
        json!({ "questionId": q, "answerText": "1" }),
    )
    .await;
    assert_eq!(
        app.post(
            &format!("/api/v1/exams/attempts/{attempt}/violation"),
            &s.student,
            json!({})
        )
        .await
        .data()["reason"],
        "Violation reason is required"
    );
    for n in 1..=5 {
        let v = app
            .post(
                &format!("/api/v1/exams/attempts/{attempt}/violation"),
                &s.student,
                json!({ "reason": "tab switch" }),
            )
            .await;
        assert_eq!(v.data()["violations"], n);
        assert_eq!(v.message(), "Violation recorded");
    }
    let monitor = app
        .get(&format!("/api/v1/exams/{id}/monitor"), &s.teacher)
        .await;
    assert_eq!(monitor.data()[0]["status"], "completed");
    assert_eq!(monitor.data()[0]["score"], 100);
    assert_eq!(monitor.data()[0]["violations"], 5);

    // Time runs out while the student is away: the next autosave submits the attempt.
    let timed = exam(
        &app,
        &s,
        json!({ "durationMinutes": 30, "startAt": at(-60), "endAt": at(60) }),
    )
    .await;
    let tq = question(&app, &s, timed, json!({ "questionText": "x", "questionType": "multiple_choice", "options": ["a", "b"], "correctAnswer": "a" })).await;
    let other_attempt = app
        .post(
            &format!("/api/v1/exams/{timed}/start"),
            &s.student,
            json!({}),
        )
        .await
        .data()["attemptId"]
        .as_i64()
        .unwrap();
    app.sql(&format!("UPDATE exam_attempts SET started_at = started_at - INTERVAL '31 minutes' WHERE id = {other_attempt}")).await;
    let expired = app
        .post(
            &format!("/api/v1/exams/attempts/{other_attempt}/answer"),
            &s.student,
            json!({ "questionId": tq, "answerText": "a" }),
        )
        .await;
    assert_eq!(
        (expired.status, expired.message()),
        (
            StatusCode::CONFLICT,
            "Exam duration has expired. Attempt automatically submitted."
        )
    );
    let status: String = sqlx::query_scalar("SELECT status FROM exam_attempts WHERE id = $1")
        .bind(other_attempt)
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(
        status, "completed",
        "the finalized result is committed even though the request failed"
    );
}

#[tokio::test]
async fn background_finalizer_and_outbox() {
    let app = TestApp::with(&[("APP_NOTIFY_EXAM_RESULTS", "true")]).await;
    let s = school(&app).await;
    let id = exam(
        &app,
        &s,
        json!({ "durationMinutes": 30, "startAt": at(-60), "endAt": at(60) }),
    )
    .await;
    question(&app, &s, id, json!({ "questionText": "x", "questionType": "true_false", "options": ["Benar", "Salah"], "correctAnswer": "Benar" })).await;
    let attempt = app
        .post(&format!("/api/v1/exams/{id}/start"), &s.student, json!({}))
        .await
        .data()["attemptId"]
        .as_i64()
        .unwrap();
    assert_eq!(
        rust_elearning_backend::jobs::finalize_expired_attempts(&app.state).await,
        0
    );
    app.sql(&format!("UPDATE exam_attempts SET started_at = started_at - INTERVAL '45 minutes' WHERE id = {attempt}")).await;
    assert_eq!(
        rust_elearning_backend::jobs::finalize_expired_attempts(&app.state).await,
        1
    );
    let (status, score): (String, i32) =
        sqlx::query_as("SELECT status, score FROM exam_attempts WHERE id = $1")
            .bind(attempt)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!((status.as_str(), score), ("completed", 0));

    let (event_type, payload): (String, String) =
        sqlx::query_as("SELECT event_type, payload FROM outbox_events WHERE aggregate_id = $1")
            .bind(attempt)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(event_type, "exam.result_ready");
    let payload: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["studentEmail"], "andi@sekolah.id");
    assert_eq!(payload["showScore"], true);
    assert_eq!(payload["score"], 0);
    assert_eq!(payload["passingScore"], 70);
    let publisher = rust_elearning_backend::jobs::Publisher::from_state(&app.state).unwrap();
    assert_eq!(
        rust_elearning_backend::jobs::publish_batch(&app.state, &publisher)
            .await
            .unwrap(),
        1
    );
    let pending: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events WHERE published_at IS NULL")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(pending, 0);
}

#[tokio::test]
async fn question_excel_import() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let id = exam(&app, &s, json!({ "status": "draft" })).await;
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    let rows: [[&str; 10]; 4] = [
        [
            "Question",
            "Type",
            "A",
            "B",
            "C",
            "D",
            "E",
            "Correct",
            "Points",
            "Explanation",
        ],
        [
            "Ibu kota Indonesia?",
            "MULTIPLE_CHOICE",
            "Jakarta",
            "Bandung",
            "Surabaya",
            "",
            "",
            "Jakarta",
            "2",
            "Sejak 1945",
        ],
        [
            "Matahari terbit di timur",
            "TRUE_FALSE",
            "",
            "",
            "",
            "",
            "",
            "Benar",
            "",
            "",
        ],
        [
            "Jelaskan fotosintesis",
            "ESSAY",
            "",
            "",
            "",
            "",
            "",
            "-",
            "5",
            "",
        ],
    ];
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            if v.is_empty() {
                continue;
            }
            match v.parse::<f64>() {
                Ok(n) if r > 0 => sheet.write_number(r as u32, c as u16, n).unwrap(),
                _ => sheet.write_string(r as u32, c as u16, *v).unwrap(),
            };
        }
    }
    let bytes = workbook.save_to_buffer().unwrap();
    let result = app
        .multipart(
            "POST",
            &format!("/api/v1/exams/{id}/questions/import-excel"),
            &s.teacher,
            vec![Part::File("file", "soal.xlsx", bytes)],
        )
        .await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.body);
    assert_eq!(result.message(), "Questions imported successfully");
    assert_eq!(result.data()["importedCount"], 3);
    let questions = app
        .get(&format!("/api/v1/exams/{id}/questions"), &s.teacher)
        .await;
    assert_eq!(
        questions.data()[0]["options"],
        json!(["Jakarta", "Bandung", "Surabaya"])
    );
    assert_eq!(questions.data()[0]["points"], 2);
    assert_eq!(questions.data()[1]["questionType"], "true_false");
    assert_eq!(questions.data()[1]["options"], json!(["Benar", "Salah"]));
    assert_eq!(questions.data()[1]["points"], 1);
    assert_eq!(questions.data()[2]["options"], json!([]));
    assert_eq!(
        app.get(&format!("/api/v1/exams/{id}"), &s.teacher)
            .await
            .data()["totalQuestions"],
        3
    );

    let removed = app
        .delete(
            &format!("/api/v1/exams/{id}/questions/{}", questions.data()[2]["id"]),
            &s.teacher,
        )
        .await;
    assert_eq!(removed.message(), "Question deleted");
    assert_eq!(
        app.get(&format!("/api/v1/exams/{id}"), &s.teacher)
            .await
            .data()["totalQuestions"],
        2
    );
}
