//! Authentication: login, forced password change, refresh-token rotation, logout, impersonation,
//! rate limits and the generic error responses.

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
async fn login_validation_and_bad_credentials() {
    let app = TestApp::spawn().await;
    let invalid = app
        .call(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(json!({ "email": "bukan-email", "password": "" })),
        )
        .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid.message(), "Validation failed");
    assert_eq!(invalid.data()["email"], "Invalid email format");
    assert_eq!(invalid.data()["password"], "Password is required");

    let wrong = app.login(ADMIN_EMAIL, "salah").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.message(), "Invalid email or password");
    let unknown = app.login("siapa@sekolah.id", "password").await;
    assert_eq!(unknown.message(), "Invalid email or password");
    assert_eq!(wrong.body["success"], false);
    assert!(wrong.body["timestamp"].is_string());
}

#[tokio::test]
async fn default_password_must_be_changed_first() {
    let app = TestApp::spawn().await;
    let login = app.login(ADMIN_EMAIL, "password").await;
    assert_eq!(login.status, StatusCode::OK);
    assert_eq!(login.message(), "Login successful");
    assert_eq!(login.data()["mustChangePassword"], true);
    assert_eq!(login.data()["roles"], json!(["ROLE_ADMIN"]));
    assert!(
        login.data().get("refreshToken").is_none(),
        "refresh token only travels in the cookie"
    );
    let cookie = login.set_cookie().unwrap();
    assert!(
        cookie.contains("refresh_token=")
            && cookie.contains("HttpOnly")
            && cookie.contains("Path=/api/v1/auth")
    );
    let token = login.data()["accessToken"].as_str().unwrap().to_string();

    let blocked = app.get("/api/v1/students", &token).await;
    assert_eq!(blocked.status, StatusCode::FORBIDDEN);
    assert_eq!(blocked.body["code"], "PASSWORD_CHANGE_REQUIRED");
    assert_eq!(
        blocked.body["message"],
        "Anda wajib mengganti password sebelum melanjutkan."
    );
    let me = app.get("/api/v1/auth/me", &token).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.data()["mustChangePassword"], true);
    assert_eq!(me.data()["teacherId"], json!(null));

    let wrong = app
        .post(
            "/api/v1/auth/change-password",
            &token,
            json!({ "currentPassword": "x", "newPassword": "Rahasia#2026" }),
        )
        .await;
    assert_eq!(
        (wrong.status, wrong.message()),
        (StatusCode::BAD_REQUEST, "Password saat ini salah")
    );
    let same = app
        .post(
            "/api/v1/auth/change-password",
            &token,
            json!({ "currentPassword": "password", "newPassword": "password" }),
        )
        .await;
    assert_eq!(
        same.message(),
        "Password baru harus berbeda dari password lama"
    );
    let common = app
        .post(
            "/api/v1/auth/change-password",
            &token,
            json!({ "currentPassword": "password", "newPassword": "Student@123" }),
        )
        .await;
    assert_eq!(
        common.message(),
        "Password tersebut terlalu umum, silakan pilih password lain"
    );
    let short = app
        .post(
            "/api/v1/auth/change-password",
            &token,
            json!({ "currentPassword": "password", "newPassword": "pendek" }),
        )
        .await;
    assert_eq!(
        short.data()["newPassword"],
        "Password must be between 8 and 72 characters"
    );

    let changed = app
        .post(
            "/api/v1/auth/change-password",
            &token,
            json!({ "currentPassword": "password", "newPassword": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK);
    assert_eq!(changed.message(), "Password changed successfully");
    assert_eq!(changed.data()["mustChangePassword"], false);
    let new_token = changed.data()["accessToken"].as_str().unwrap();
    assert_eq!(
        app.get("/api/v1/students", new_token).await.status,
        StatusCode::OK
    );
    // The old refresh token was revoked with every other session.
    let old_cookie = login.refresh_cookie().unwrap();
    let reuse = app
        .call_with(
            "POST",
            "/api/v1/auth/refresh",
            None,
            None,
            &[("cookie", &old_cookie)],
        )
        .await;
    assert_eq!(reuse.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refresh_tokens_rotate_and_logout_revokes() {
    let app = TestApp::spawn().await;
    app.admin().await;
    let login = app.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let first = login.refresh_cookie().unwrap();

    let refreshed = app
        .call_with(
            "POST",
            "/api/v1/auth/refresh",
            None,
            None,
            &[("cookie", &first)],
        )
        .await;
    assert_eq!(refreshed.status, StatusCode::OK, "{:?}", refreshed.body);
    assert_eq!(refreshed.message(), "Token refreshed successfully");
    let second = refreshed.refresh_cookie().unwrap();
    assert_ne!(first, second);

    // A refresh token works exactly once.
    let replay = app
        .call_with(
            "POST",
            "/api/v1/auth/refresh",
            None,
            None,
            &[("cookie", &first)],
        )
        .await;
    assert_eq!(replay.status, StatusCode::UNAUTHORIZED);
    assert_eq!(replay.message(), "Invalid email or password");

    // The body is accepted when there is no cookie.
    let token_value = second.split_once('=').unwrap().1.to_string();
    let logout = app
        .call(
            "POST",
            "/api/v1/auth/logout",
            None,
            Some(json!({ "refreshToken": token_value })),
        )
        .await;
    assert_eq!(logout.status, StatusCode::OK);
    assert_eq!(logout.message(), "Logged out");
    assert!(logout.body.get("data").is_none());
    assert!(logout.set_cookie().unwrap().contains("Max-Age=0"));
    let after = app
        .call_with(
            "POST",
            "/api/v1/auth/refresh",
            None,
            None,
            &[("cookie", &second)],
        )
        .await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);

    // An access token is never accepted as a refresh token.
    let access = login.data()["accessToken"].as_str().unwrap();
    let wrong_type = app
        .call(
            "POST",
            "/api/v1/auth/refresh",
            None,
            Some(json!({ "refreshToken": access })),
        )
        .await;
    assert_eq!(wrong_type.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn unauthenticated_and_forbidden_requests() {
    let app = TestApp::spawn().await;
    let none = app.call("GET", "/api/v1/exams", None, None).await;
    assert_eq!(none.status, StatusCode::UNAUTHORIZED);
    assert!(
        none.raw.is_empty(),
        "401 has no body so the frontend refreshes"
    );
    let garbage = app
        .call("GET", "/api/v1/exams", Some("not-a-jwt"), None)
        .await;
    assert_eq!(garbage.status, StatusCode::UNAUTHORIZED);

    let s = school(&app).await;
    let denied = app
        .post(
            "/api/v1/students",
            &s.teacher,
            json!({ "name": "X", "email": "x@x.id", "nis": "9", "gender": "M" }),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(denied.message(), "Access Denied");
    let admin_area = app
        .post("/api/v1/admin/impersonate/1", &s.teacher, json!({}))
        .await;
    assert_eq!(admin_area.status, StatusCode::FORBIDDEN);
    let grades = app.get("/api/v1/student/grades", &s.teacher).await;
    assert_eq!(grades.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn deactivated_users_lose_access_immediately() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    assert_eq!(
        app.get("/api/v1/exams", &s.student).await.status,
        StatusCode::OK
    );
    app.sql("UPDATE users SET is_active = FALSE WHERE email = 'andi@sekolah.id'")
        .await;
    assert_eq!(
        app.get("/api/v1/exams", &s.student).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.login("andi@sekolah.id", "Siswa#2026").await.message(),
        "Invalid email or password"
    );
}

#[tokio::test]
async fn impersonation_round_trip() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let student_user: i64 =
        sqlx::query_scalar("SELECT id FROM users WHERE email = 'andi@sekolah.id'")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    let start = app
        .post(
            &format!("/api/v1/admin/impersonate/{student_user}"),
            &s.admin,
            json!({}),
        )
        .await;
    assert_eq!(start.status, StatusCode::OK, "{:?}", start.body);
    assert_eq!(start.message(), "Impersonation started successfully");
    assert_eq!(start.data()["roles"], json!(["ROLE_STUDENT"]));
    assert!(start.data()["impersonatorAdminId"].as_i64().is_some());
    let token = start.data()["accessToken"].as_str().unwrap();
    let me = app.get("/api/v1/auth/me", token).await;
    assert_eq!(me.data()["impersonated"], true);
    assert_eq!(me.data()["classroomName"], "X IPA 1");
    assert_eq!(me.data()["studentId"], s.student_id);

    let no_password_change = app
        .post(
            "/api/v1/auth/change-password",
            token,
            json!({ "currentPassword": "a", "newPassword": "Rahasia#2026" }),
        )
        .await;
    assert_eq!(no_password_change.status, StatusCode::FORBIDDEN);
    assert_eq!(
        no_password_change.message(),
        "Tidak dapat mengganti password saat impersonasi"
    );

    let back = app
        .post("/api/v1/admin/stop-impersonate", token, json!({}))
        .await;
    assert_eq!(back.status, StatusCode::OK);
    assert_eq!(back.message(), "Returned to admin session");
    assert_eq!(back.data()["roles"], json!(["ROLE_ADMIN"]));
    assert!(back.data().get("impersonatorAdminId").is_none());

    let not_impersonating = app
        .post("/api/v1/admin/stop-impersonate", &s.admin, json!({}))
        .await;
    assert_eq!(not_impersonating.status, StatusCode::BAD_REQUEST);
    let admin_target = app
        .post("/api/v1/admin/impersonate/1", &s.admin, json!({}))
        .await;
    assert_eq!(admin_target.status, StatusCode::FORBIDDEN);
    assert_eq!(
        admin_target.message(),
        "Cannot impersonate another admin or yourself"
    );
}

#[tokio::test]
async fn login_is_rate_limited_per_account() {
    let app = TestApp::spawn().await;
    for _ in 0..5 {
        assert_eq!(
            app.login("korban@sekolah.id", "tebak").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let blocked = app.login("korban@sekolah.id", "tebak").await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(blocked.headers.get("retry-after").unwrap(), "60");
    assert!(blocked.message().contains("untuk akun ini"));
    // Other accounts are not affected.
    assert_eq!(
        app.login("lain@sekolah.id", "tebak").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn general_api_limit_counts_per_user() {
    let app = TestApp::with(&[("APP_RATE_LIMIT_API_PER_USER", "30")]).await;
    let s = school(&app).await;
    // The student's budget is separate from the admin's (who did the setup).
    for _ in 0..30 {
        assert_eq!(
            app.get("/api/v1/classrooms", &s.student).await.status,
            StatusCode::OK
        );
    }
    let blocked = app.get("/api/v1/classrooms", &s.student).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        blocked
            .headers
            .get("x-ratelimit-retry-after-seconds")
            .unwrap(),
        "60"
    );
    assert_eq!(
        blocked.body,
        json!({ "success": false, "message": "Batas permintaan API terlampaui. Silakan kurangi frekuensi permintaan Anda.", "data": null })
    );
    assert_eq!(
        app.get("/api/v1/classrooms", &s.other_student).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn self_registration_is_off_by_default() {
    let app = TestApp::spawn().await;
    let body = json!({ "name": "Baru", "email": "baru@sekolah.id", "password": "Rahasia#2026" });
    let off = app
        .call("POST", "/api/v1/auth/register", None, Some(body.clone()))
        .await;
    assert_eq!(off.status, StatusCode::FORBIDDEN);
    assert_eq!(off.message(), "Self-registration is disabled");

    let open = TestApp::with(&[("APP_REGISTRATION_ENABLED", "true")]).await;
    let ok = open
        .call("POST", "/api/v1/auth/register", None, Some(body.clone()))
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    assert_eq!(ok.data()["roles"], json!(["ROLE_STUDENT"]));
    let again = open
        .call("POST", "/api/v1/auth/register", None, Some(body))
        .await;
    assert_eq!(again.message(), "Email already registered: baru@sekolah.id");
}

#[tokio::test]
async fn demo_mode_skips_the_password_change() {
    let app = TestApp::with(&[("APP_DEMO_MODE", "true")]).await;
    let login = app.login(ADMIN_EMAIL, "password").await;
    assert_eq!(login.data()["mustChangePassword"], false);
    let token = login.data()["accessToken"].as_str().unwrap();
    assert_eq!(
        app.get("/api/v1/students", token).await.status,
        StatusCode::OK
    );
    let change = app
        .post(
            "/api/v1/auth/change-password",
            token,
            json!({ "currentPassword": "password", "newPassword": "Rahasia#2026" }),
        )
        .await;
    assert_eq!(
        change.message(),
        "Ganti password dinonaktifkan pada mode demo"
    );
}

#[tokio::test]
async fn health_and_security_headers() {
    let app = TestApp::spawn().await;
    let health = app.call("GET", "/health", None, None).await;
    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.body["status"], "UP");
    assert_eq!(
        app.call("GET", "/health/liveness", None, None).await.body["status"],
        "UP"
    );
    assert_eq!(
        health.headers.get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(
        app.call("GET", "/metrics", None, None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn audit_log_records_security_events() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;

    // Failed sign-ins are recorded with a reason; the response itself stays generic.
    assert_eq!(
        app.login("andi@sekolah.id", "salah-total").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.login("hantu@sekolah.id", "apa-saja").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Impersonation: start, one write while impersonating, stop.
    let student_user: i64 =
        sqlx::query_scalar("SELECT id FROM users WHERE email = 'andi@sekolah.id'")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    let start = app
        .post(
            &format!("/api/v1/admin/impersonate/{student_user}"),
            &s.admin,
            json!({}),
        )
        .await;
    let token = start.data()["accessToken"].as_str().unwrap().to_string();
    let refused = app
        .post(
            "/api/v1/auth/change-password",
            &token,
            json!({ "currentPassword": "a", "newPassword": "Rahasia#2026" }),
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    app.post("/api/v1/admin/stop-impersonate", &token, json!({}))
        .await;

    let logs = app
        .get("/api/v1/admin/audit-logs?limit=200", &s.admin)
        .await;
    assert_eq!(logs.status, StatusCode::OK, "{:?}", logs.body);
    let entries = logs.data().as_array().unwrap().clone();
    let find = |action: &str| {
        entries
            .iter()
            .filter(|e| e["action"] == action)
            .cloned()
            .collect::<Vec<_>>()
    };

    // Account creation by the admin in the school fixture, with whether a temporary password was issued.
    let created = find("user.student.created");
    assert_eq!(created.len(), 2);
    assert_eq!(created[0]["actorEmail"], ADMIN_EMAIL);
    assert_eq!(created[0]["details"]["temporaryPasswordIssued"], true);
    assert_eq!(
        find("user.teacher.created")[1]["details"]["temporaryPasswordIssued"],
        false
    );

    let failed = find("auth.login.failed");
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0]["actorEmail"], "hantu@sekolah.id");
    assert_eq!(failed[0]["details"]["reason"], "unknown_email");
    assert_eq!(failed[1]["details"]["reason"], "wrong_password");
    assert!(failed[0]["actorUserId"].is_null());

    assert!(!find("auth.login.succeeded").is_empty());
    assert_eq!(
        find("auth.password.changed").len(),
        5,
        "admin + 4 school accounts changed their first password"
    );

    let started = &find("impersonation.started")[0];
    assert_eq!(started["actorEmail"], ADMIN_EMAIL);
    assert_eq!(started["targetType"], "user");
    assert_eq!(started["targetId"], student_user);
    assert_eq!(started["details"]["targetEmail"], "andi@sekolah.id");

    // Writes made while impersonating name both the user and the admin behind them.
    // Newest first: the stop request itself, then the refused password change.
    let during = find("impersonation.request");
    assert_eq!(during.len(), 2);
    assert_eq!(
        during[0]["details"]["path"],
        "/api/v1/admin/stop-impersonate"
    );
    assert_eq!(during[1]["actorEmail"], "andi@sekolah.id");
    assert_eq!(during[1]["impersonatorEmail"], ADMIN_EMAIL);
    assert_eq!(during[1]["details"]["method"], "POST");
    assert_eq!(during[1]["details"]["path"], "/api/v1/auth/change-password");
    assert_eq!(during[1]["details"]["status"], 403);
    let stopped = &find("impersonation.stopped")[0];
    assert_eq!(stopped["impersonatorEmail"], ADMIN_EMAIL);

    // Newest first, prefix filter and keyset pagination.
    let ids: Vec<i64> = entries.iter().map(|e| e["id"].as_i64().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] > w[1]));
    let logins = app
        .get("/api/v1/admin/audit-logs?action=auth.login", &s.admin)
        .await;
    assert!(
        logins
            .data()
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["action"].as_str().unwrap().starts_with("auth.login"))
    );
    let older = app
        .get(
            &format!("/api/v1/admin/audit-logs?before={}&limit=1", ids[0]),
            &s.admin,
        )
        .await;
    assert_eq!(older.data()[0]["id"], ids[1]);

    // Only admins can read the trail.
    assert_eq!(
        app.get("/api/v1/admin/audit-logs", &s.teacher).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/v1/admin/audit-logs", &s.student).await.status,
        StatusCode::FORBIDDEN
    );
}
