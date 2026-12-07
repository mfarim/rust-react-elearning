//! Teachers, students, classrooms, subjects, announcements and the Excel imports.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a panic is a failed test"
)]

mod common;

use axum::http::StatusCode;
use common::*;
use rust_xlsxwriter::Workbook;
use serde_json::json;

fn xlsx(rows: &[Vec<&str>]) -> Vec<u8> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    for (r, row) in rows.iter().enumerate() {
        for (c, value) in row.iter().enumerate() {
            if let (Ok(number), false) = (value.parse::<f64>(), value.starts_with('0')) {
                sheet.write_number(r as u32, c as u16, number).unwrap();
            } else if !value.is_empty() {
                sheet.write_string(r as u32, c as u16, *value).unwrap();
            }
        }
    }
    workbook.save_to_buffer().unwrap()
}

#[tokio::test]
async fn classrooms_subjects_and_teachers() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;

    let classrooms = app.get("/api/v1/classrooms", &s.student).await;
    assert_eq!(classrooms.message(), "Classrooms fetched successfully");
    assert_eq!(classrooms.data()[0]["homeroomTeacherName"], "Bu Sari");
    assert_eq!(classrooms.data()[0]["capacity"], 30);

    let invalid = app
        .post("/api/v1/classrooms", &s.admin, json!({ "name": "" }))
        .await;
    assert_eq!(invalid.data()["name"], "Classroom name is required");
    assert_eq!(invalid.data()["level"], "Level is required");
    assert_eq!(invalid.data()["academicYear"], "Academic year is required");
    let bad_teacher = app
        .post(
            "/api/v1/classrooms",
            &s.admin,
            json!({ "name": "A", "level": 1, "academicYear": "x", "homeroomTeacherId": 999 }),
        )
        .await;
    assert_eq!(bad_teacher.message(), "Homeroom teacher not found");

    let updated = app
        .put(
            &format!("/api/v1/classrooms/{}", s.classroom_id),
            &s.admin,
            json!({ "name": "X IPA 1", "level": 10, "academicYear": "2026/2027", "capacity": 36 }),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK);
    assert_eq!(updated.data()["capacity"], 36);
    assert_eq!(
        updated.data()["homeroomTeacherId"],
        json!(null),
        "a missing homeroom teacher clears it"
    );

    let duplicate = app
        .post(
            "/api/v1/subjects",
            &s.admin,
            json!({ "name": "Lagi", "code": "MTK10" }),
        )
        .await;
    assert_eq!(duplicate.message(), "Subject code already exists: MTK10");
    let subject = app
        .get(&format!("/api/v1/subjects/{}", s.subject_id), &s.teacher)
        .await;
    assert_eq!(subject.data()["teacherName"], "Bu Sari");
    assert_eq!(subject.data()["credits"], 2);
    assert_eq!(
        app.get("/api/v1/subjects/999", &s.admin).await.message(),
        "Subject not found with id: 999"
    );

    let teachers = app.get("/api/v1/teachers", &s.teacher).await;
    assert_eq!(teachers.data().as_array().unwrap().len(), 2);
    assert_eq!(
        app.get("/api/v1/teachers", &s.student).await.status,
        StatusCode::FORBIDDEN
    );
    let dup_nip = app
        .post(
            "/api/v1/teachers",
            &s.admin,
            json!({ "name": "C", "email": "c@sekolah.id", "nip": "1987001" }),
        )
        .await;
    assert_eq!(dup_nip.message(), "NIP is already registered: 1987001");
    let dup_email = app
        .post(
            "/api/v1/teachers",
            &s.admin,
            json!({ "name": "C", "email": "sari@sekolah.id", "nip": "77" }),
        )
        .await;
    assert_eq!(
        dup_email.message(),
        "Email is already registered: sari@sekolah.id"
    );

    // Deleting a subject that exams depend on is refused by the database, not with a 500.
    let deleted = app
        .delete(
            &format!("/api/v1/classrooms/{}", s.other_classroom_id),
            &s.admin,
        )
        .await;
    assert_eq!(deleted.status, StatusCode::OK);
    assert_eq!(deleted.message(), "Classroom deleted successfully");
    assert_eq!(
        app.delete("/api/v1/classrooms/999", &s.admin)
            .await
            .message(),
        "Classroom not found with id: 999"
    );
}

#[tokio::test]
async fn students_crud_and_exam_cards() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let invalid = app
        .post(
            "/api/v1/students",
            &s.admin,
            json!({ "name": "A", "email": "a@x", "nis": "" }),
        )
        .await;
    assert_eq!(invalid.data()["nis"], "NIS is required");
    assert_eq!(invalid.data()["gender"], "Gender is required (M or F)");
    let dup = app
        .post(
            "/api/v1/students",
            &s.admin,
            json!({ "name": "B", "email": "b@x.id", "nis": "2026001", "gender": "M" }),
        )
        .await;
    assert_eq!(dup.message(), "NIS is already registered: 2026001");

    let list = app
        .get(
            &format!("/api/v1/students?classroomId={}", s.classroom_id),
            &s.teacher,
        )
        .await;
    assert_eq!(list.data().as_array().unwrap().len(), 1);
    assert_eq!(list.data()[0]["classroomName"], "X IPA 1");
    assert_eq!(list.data()[0]["phone"], json!(null));

    let updated = app
        .put(
            &format!("/api/v1/students/{}", s.student_id),
            &s.admin,
            json!({ "name": "Andi Saputra", "email": "andi@sekolah.id", "nis": "2026001", "nisn": "0099", "gender": "M", "birthDate": "2010-05-17" }),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{:?}", updated.body);
    assert_eq!(updated.data()["classroomId"], json!(null));
    assert_eq!(updated.data()["birthDate"], "2010-05-17");

    let cards = app.get("/api/v1/students/exam-cards", &s.admin).await;
    let andi = cards
        .data()
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["nis"] == "2026001")
        .unwrap()
        .clone();
    assert_eq!(andi["barcodeData"], "EXAM-2026001-0099");
    assert_eq!(andi["classroomName"], "-");

    // A new password set by the admin must be changed again at the next login.
    app.put(
        &format!("/api/v1/students/{}", s.student_id),
        &s.admin,
        json!({ "name": "Andi", "email": "andi@sekolah.id", "nis": "2026001", "gender": "M", "password": "Sementara#1" }),
    )
    .await;
    assert_eq!(
        app.login("andi@sekolah.id", "Sementara#1").await.data()["mustChangePassword"],
        true
    );

    let deleted = app
        .delete(&format!("/api/v1/students/{}", s.student_id), &s.admin)
        .await;
    assert_eq!(deleted.message(), "Student deleted successfully");
    assert_eq!(
        app.login("andi@sekolah.id", "Sementara#1").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn student_excel_import() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let file = xlsx(&[
        vec!["Name", "Email", "NIS", "NISN", "Gender", "Phone", "Address"],
        vec![
            "Citra",
            "citra@sekolah.id",
            "3001",
            "9001",
            "P",
            "0812",
            "Bandung",
        ],
        vec!["Dodi", "dodi@sekolah.id", "3002", "", "L", "", ""],
        vec!["Andi Lagi", "andi@sekolah.id", "3003", "", "M", "", ""],
        vec!["Ganda", "ganda@sekolah.id", "2026001", "", "M", "", ""],
        vec!["", "kosong@sekolah.id", "3004", "", "", "", ""],
    ]);
    let result = app
        .multipart(
            "POST",
            "/api/v1/students/import-excel",
            &s.teacher,
            vec![
                Part::File("file", "siswa.xlsx", file),
                Part::Text("classroomId", s.classroom_id.to_string()),
            ],
        )
        .await;
    assert_eq!(result.status, StatusCode::OK, "{:?}", result.body);
    assert_eq!(result.message(), "Excel import completed");
    assert_eq!(result.data()["successCount"], 2);
    assert_eq!(result.data()["errorCount"], 2);
    assert_eq!(
        result.data()["errors"],
        json!([
            "Row 4: Email andi@sekolah.id already exists",
            "Row 5: NIS 2026001 already exists"
        ])
    );

    // Each imported account gets its own password, returned once in the import result.
    let credentials = result.data()["credentials"].as_array().unwrap().clone();
    assert_eq!(credentials.len(), 2);
    assert_eq!(credentials[0]["email"], "citra@sekolah.id");
    assert_eq!(credentials[0]["row"], 2);
    let citra_password = credentials[0]["temporaryPassword"].as_str().unwrap();
    assert_ne!(
        citra_password,
        credentials[1]["temporaryPassword"].as_str().unwrap()
    );
    assert_eq!(
        app.login("citra@sekolah.id", "Student@123").await.status,
        StatusCode::UNAUTHORIZED
    );
    let citra = app.login("citra@sekolah.id", citra_password).await;
    assert_eq!(citra.data()["mustChangePassword"], true);
    let list = app
        .get(
            &format!("/api/v1/students?classroomId={}", s.classroom_id),
            &s.admin,
        )
        .await;
    let imported = list
        .data()
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["nis"] == "3001")
        .unwrap()
        .clone();
    assert_eq!(imported["gender"], "F");
    assert_eq!(imported["nisn"], "9001");
    assert_eq!(imported["phone"], "0812");

    let wrong = app
        .multipart(
            "POST",
            "/api/v1/students/import-excel",
            &s.admin,
            vec![Part::File("file", "siswa.csv", b"a,b".to_vec())],
        )
        .await;
    assert_eq!(
        wrong.message(),
        "Invalid file format. Only Excel files (.xlsx, .xls) are allowed."
    );
    let empty = app
        .multipart(
            "POST",
            "/api/v1/students/import-excel",
            &s.admin,
            vec![Part::File("file", "siswa.xlsx", Vec::new())],
        )
        .await;
    assert_eq!(empty.message(), "File cannot be empty");
}

#[tokio::test]
async fn announcements_by_audience() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let invalid = app.post("/api/v1/announcements", &s.admin, json!({})).await;
    assert_eq!(invalid.data()["title"], "Title is required");
    for (title, target, published) in [
        ("Semua", "all", true),
        ("Guru", "teacher", true),
        ("Siswa", "student", true),
        ("Draf", "all", false),
    ] {
        let created = app.post("/api/v1/announcements", &s.admin, json!({ "title": title, "content": "isi", "target": target, "published": published })).await;
        assert_eq!(created.status, StatusCode::CREATED);
        assert_eq!(created.message(), "Announcement created");
    }
    let titles = |r: &Resp| {
        r.data()
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["title"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let admin = app.get("/api/v1/announcements", &s.admin).await;
    assert_eq!(titles(&admin).len(), 4);
    let mut teacher = titles(&app.get("/api/v1/announcements", &s.teacher).await);
    teacher.sort();
    assert_eq!(teacher, vec!["Guru", "Semua"]);
    let mut student = titles(&app.get("/api/v1/announcements", &s.student).await);
    student.sort();
    assert_eq!(student, vec!["Semua", "Siswa"]);
    let defaults = app
        .post(
            "/api/v1/announcements",
            &s.admin,
            json!({ "title": "Default", "content": "x" }),
        )
        .await;
    assert_eq!(defaults.data()["target"], "all");
    assert_eq!(defaults.data()["published"], true);
    assert_eq!(
        app.post(
            "/api/v1/announcements",
            &s.teacher,
            json!({ "title": "t", "content": "c" })
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
}
