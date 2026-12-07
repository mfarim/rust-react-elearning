//! Learning materials with uploads, file download authorization, assignments and discussions.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a panic is a failed test"
)]

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::json;

#[tokio::test]
async fn materials_with_files_and_access_rules() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let data = json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Bab 1", "type": "document", "published": true });
    let created = app
        .multipart(
            "POST",
            "/api/v1/materials",
            &s.teacher,
            vec![
                Part::Json("data", data),
                Part::File("file", "bab1.pdf", b"%PDF-1.4 test".to_vec()),
            ],
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(created.message(), "Material created successfully");
    let material_id = created.data()["id"].as_i64().unwrap();
    let file_url = created.data()["fileUrl"].as_str().unwrap().to_string();
    assert!(file_url.starts_with("/api/v1/files/materials/") && file_url.ends_with(".pdf"));
    assert_eq!(created.data()["classroomName"], "X IPA 1");
    assert_eq!(created.data()["totalViews"], 0);

    let invalid = app
        .multipart(
            "POST",
            "/api/v1/materials",
            &s.teacher,
            vec![Part::Json("data", json!({ "title": "" }))],
        )
        .await;
    assert_eq!(invalid.data()["subjectId"], "Subject ID is required");
    assert_eq!(
        invalid.data()["type"],
        "Type is required (e.g. PDF, VIDEO, ARTICLE)"
    );
    let bad_link = app
        .multipart("POST", "/api/v1/materials", &s.teacher, vec![Part::Json("data", json!({ "subjectId": s.subject_id, "title": "L", "type": "link", "fileUrl": "javascript:alert(1)" }))])
        .await;
    assert_eq!(
        bad_link.message(),
        "Tautan lampiran harus berupa URL http:// atau https:// yang valid"
    );
    let script = app
        .multipart(
            "POST",
            "/api/v1/materials",
            &s.teacher,
            vec![
                Part::Json(
                    "data",
                    json!({ "subjectId": s.subject_id, "title": "X", "type": "document" }),
                ),
                Part::File("file", "x.html", b"<script>".to_vec()),
            ],
        )
        .await;
    assert_eq!(
        script.message(),
        "File type not allowed (.html). Only safe documents and media formats are permitted."
    );
    let draft = app
        .multipart("POST", "/api/v1/materials", &s.teacher, vec![Part::Json("data", json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Draf", "type": "text" }))])
        .await;
    let draft_id = draft.data()["id"].as_i64().unwrap();

    // The student sees only published materials of their classroom.
    let list = app.get("/api/v1/materials", &s.student).await;
    assert_eq!(list.data().as_array().unwrap().len(), 1);
    assert_eq!(list.data()[0]["hasViewed"], false);
    assert_eq!(
        app.get("/api/v1/materials", &s.other_student)
            .await
            .data()
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        app.get(&format!("/api/v1/materials/{draft_id}"), &s.student)
            .await
            .message(),
        "Material is not published"
    );
    assert_eq!(
        app.get(
            &format!("/api/v1/materials/{material_id}"),
            &s.other_student
        )
        .await
        .message(),
        "You are not authorized to view this material"
    );

    // Downloads: inline PDF for the class, 404 for everyone else's students.
    let download = app.get(&file_url, &s.student).await;
    assert_eq!(download.status, StatusCode::OK);
    assert_eq!(download.raw, b"%PDF-1.4 test");
    assert_eq!(
        download.headers.get("content-type").unwrap(),
        "application/pdf"
    );
    assert!(
        download
            .headers
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("inline; filename=")
    );
    assert_eq!(
        download.headers.get("cache-control").unwrap(),
        "private, no-store"
    );
    assert_eq!(
        app.get(&file_url, &s.other_student).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get("/api/v1/files/materials/../../etc/passwd", &s.admin)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get("/api/v1/files/materials/a.svg", &s.admin)
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // Views are counted once per student.
    for _ in 0..2 {
        let viewed = app
            .post(
                &format!("/api/v1/materials/{material_id}/views"),
                &s.student,
                json!({}),
            )
            .await;
        assert_eq!(viewed.message(), "View recorded");
    }
    let detail = app
        .get(&format!("/api/v1/materials/{material_id}"), &s.student)
        .await;
    assert_eq!(detail.data()["hasViewed"], true);
    assert_eq!(detail.data()["totalViews"], 1);
    let viewers = app
        .get(
            &format!("/api/v1/materials/{material_id}/viewers"),
            &s.teacher,
        )
        .await;
    assert_eq!(viewers.data()[0]["studentName"], "Andi");
    let not_owner = app
        .get(
            &format!("/api/v1/materials/{material_id}/viewers"),
            &s.other_teacher,
        )
        .await;
    assert_eq!(
        not_owner.message(),
        "You are not allowed to view analytics for this material"
    );

    // Replacing the file removes the old one.
    let replaced = app
        .multipart(
            "PUT",
            &format!("/api/v1/materials/{material_id}"),
            &s.teacher,
            vec![
                Part::Json("data", json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Bab 1 (revisi)", "type": "document", "published": true })),
                Part::File("file", "bab1-v2.pdf", b"%PDF v2".to_vec()),
            ],
        )
        .await;
    assert_eq!(replaced.status, StatusCode::OK, "{:?}", replaced.body);
    assert_ne!(replaced.data()["fileUrl"], file_url.as_str());
    assert_eq!(
        app.get(&file_url, &s.admin).await.status,
        StatusCode::NOT_FOUND
    );
    let foreign = app
        .delete(
            &format!("/api/v1/materials/{material_id}"),
            &s.other_teacher,
        )
        .await;
    assert_eq!(
        foreign.message(),
        "You are not allowed to delete this material"
    );
    assert_eq!(
        app.delete(&format!("/api/v1/materials/{material_id}"), &s.teacher)
            .await
            .message(),
        "Material deleted successfully"
    );
}

#[tokio::test]
async fn assignments_submissions_and_grading() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let missing = app
        .post("/api/v1/assignments", &s.teacher, json!({ "title": "" }))
        .await;
    assert_eq!(missing.data()["dueDate"], "Due date is required");
    assert_eq!(missing.data()["classroomId"], "Classroom ID is required");

    let created = app
        .post(
            "/api/v1/assignments",
            &s.teacher,
            json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "PR 1", "maxScore": 80,
                    "dueDate": "2099-01-01T23:59", "status": "published" }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.data()["id"].as_i64().unwrap();
    assert_eq!(created.data()["dueDate"], "2099-01-01T23:59:00");
    assert_eq!(created.data()["hasSubmitted"], false);

    assert_eq!(
        app.get(&format!("/api/v1/assignments/{id}"), &s.other_student)
            .await
            .message(),
        "Assignment is not for your class"
    );
    let other_class = app
        .multipart(
            "POST",
            &format!("/api/v1/assignments/{id}/submit"),
            &s.other_student,
            vec![],
        )
        .await;
    assert_eq!(
        other_class.message(),
        "This assignment is not for your class"
    );

    let submitted = app
        .multipart(
            "POST",
            &format!("/api/v1/assignments/{id}/submit"),
            &s.student,
            vec![
                Part::Text("notes", "Selesai".into()),
                Part::File("file", "jawaban.docx", b"PK docx".to_vec()),
            ],
        )
        .await;
    assert_eq!(submitted.status, StatusCode::OK, "{:?}", submitted.body);
    assert_eq!(submitted.message(), "Assignment submitted successfully");
    assert_eq!(submitted.data()["status"], "submitted");
    let submission_id = submitted.data()["id"].as_i64().unwrap();
    let path = submitted.data()["filePath"].as_str().unwrap().to_string();
    assert!(path.starts_with("submissions/"));

    // Only the student, the owning teacher and admins can download the submission.
    assert_eq!(
        app.get(&format!("/api/v1/files/{path}"), &s.student)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        app.get(&format!("/api/v1/files/{path}"), &s.teacher)
            .await
            .status,
        StatusCode::OK
    );
    let docx = app.get(&format!("/api/v1/files/{path}"), &s.admin).await;
    assert!(
        docx.headers
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(
        app.get(&format!("/api/v1/files/{path}"), &s.other_teacher)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get(&format!("/api/v1/files/{path}"), &s.other_student)
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let student_view = app
        .get(&format!("/api/v1/assignments/{id}"), &s.student)
        .await;
    assert_eq!(student_view.data()["hasSubmitted"], true);
    assert_eq!(student_view.data()["studentSubmissionStatus"], "submitted");

    let over = app
        .post(
            &format!("/api/v1/assignments/submissions/{submission_id}/grade"),
            &s.teacher,
            json!({ "score": 90 }),
        )
        .await;
    assert_eq!(
        over.message(),
        "Score cannot exceed the assignment max score (80)"
    );
    let too_high = app
        .post(
            &format!("/api/v1/assignments/submissions/{submission_id}/grade"),
            &s.teacher,
            json!({ "score": 101 }),
        )
        .await;
    assert_eq!(too_high.data()["score"], "Score cannot exceed 100");
    let foreign = app
        .post(
            &format!("/api/v1/assignments/submissions/{submission_id}/grade"),
            &s.other_teacher,
            json!({ "score": 70 }),
        )
        .await;
    assert_eq!(
        foreign.message(),
        "You are not authorized for this assignment"
    );
    let graded = app
        .post(
            &format!("/api/v1/assignments/submissions/{submission_id}/grade"),
            &s.teacher,
            json!({ "score": 75, "feedback": "Bagus" }),
        )
        .await;
    assert_eq!(graded.message(), "Submission graded successfully");
    assert_eq!(graded.data()["status"], "graded");

    let resubmit = app
        .multipart(
            "POST",
            &format!("/api/v1/assignments/{id}/submit"),
            &s.student,
            vec![Part::Text("notes", "lagi".into())],
        )
        .await;
    assert_eq!(resubmit.status, StatusCode::CONFLICT);
    assert_eq!(
        resubmit.message(),
        "Tugas sudah dinilai dan tidak dapat dikirim ulang"
    );
    let submissions = app
        .get(&format!("/api/v1/assignments/{id}/submissions"), &s.teacher)
        .await;
    assert_eq!(submissions.data()[0]["studentNis"], "2026001");

    // Grades: the assignment counts for the subject.
    let report = app.get("/api/v1/student/grades", &s.student).await;
    assert_eq!(report.message(), "Grade report fetched");
    assert_eq!(report.data()["subjects"][0]["avgAssignmentScore"], 75);
    assert_eq!(report.data()["subjects"][0]["overallScore"], 75);
    assert_eq!(report.data()["overallGpa"], 75);
    assert_eq!(report.data()["classroomName"], "X IPA 1");
}

#[tokio::test]
async fn late_submissions_and_discussions() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let late = app
        .post(
            "/api/v1/assignments",
            &s.teacher,
            json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Lewat", "dueDate": "2020-01-01T00:00", "status": "published" }),
        )
        .await;
    let late_id = late.data()["id"].as_i64().unwrap();
    let rejected = app
        .multipart(
            "POST",
            &format!("/api/v1/assignments/{late_id}/submit"),
            &s.student,
            vec![],
        )
        .await;
    assert_eq!(rejected.status, StatusCode::CONFLICT);
    assert_eq!(
        rejected.message(),
        "Submission deadline has passed and late submissions are not allowed."
    );

    let draft = app
        .post("/api/v1/assignments", &s.teacher, json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Draf", "dueDate": "2099-01-01T00:00" }))
        .await;
    assert_eq!(draft.data()["status"], "draft");
    let draft_id = draft.data()["id"].as_i64().unwrap();
    assert_eq!(
        app.get(
            &format!("/api/v1/assignments/{draft_id}/discussions"),
            &s.student
        )
        .await
        .message(),
        "Assignment is not published"
    );
    assert_eq!(
        app.get("/api/v1/assignments", &s.student)
            .await
            .data()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let question = app
        .post(
            &format!("/api/v1/assignments/{late_id}/discussions"),
            &s.student,
            json!({ "message": "Boleh telat?" }),
        )
        .await;
    assert_eq!(question.status, StatusCode::OK, "{:?}", question.body);
    assert_eq!(question.message(), "Comment posted");
    assert_eq!(question.data()["userRole"], "ROLE_STUDENT");
    assert_eq!(question.data()["replies"], json!([]));
    let parent = question.data()["id"].as_i64().unwrap();
    let reply = app
        .post(
            &format!("/api/v1/assignments/{late_id}/discussions"),
            &s.teacher,
            json!({ "message": "Tidak", "parentId": parent }),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    let empty = app
        .post(
            &format!("/api/v1/assignments/{late_id}/discussions"),
            &s.teacher,
            json!({ "message": " " }),
        )
        .await;
    assert_eq!(empty.data()["message"], "Message cannot be empty");
    let wrong_parent = app
        .post(
            &format!("/api/v1/assignments/{draft_id}/discussions"),
            &s.teacher,
            json!({ "message": "x", "parentId": parent }),
        )
        .await;
    assert_eq!(
        wrong_parent.message(),
        "Parent discussion does not belong to this assignment"
    );
    assert_eq!(
        app.get(
            &format!("/api/v1/assignments/{late_id}/discussions"),
            &s.other_student
        )
        .await
        .message(),
        "This assignment is not accessible to your classroom"
    );
    assert_eq!(
        app.get(
            &format!("/api/v1/assignments/{late_id}/discussions"),
            &s.other_teacher
        )
        .await
        .message(),
        "You are not authorized for this assignment"
    );

    let thread = app
        .get(
            &format!("/api/v1/assignments/{late_id}/discussions"),
            &s.student,
        )
        .await;
    assert_eq!(thread.message(), "Discussions fetched");
    assert_eq!(thread.data().as_array().unwrap().len(), 1);
    assert_eq!(thread.data()[0]["replies"][0]["message"], "Tidak");
    assert_eq!(thread.data()[0]["replies"][0]["userRole"], "ROLE_TEACHER");
}
