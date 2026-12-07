//! Test harness: each test gets its own PostgreSQL database (migrated from scratch), the shared
//! Redis, in-memory file storage, and the real router with the whole security chain.
//!
//! Needs PostgreSQL and Redis. Defaults: `postgres://postgres:postgres@localhost:5432/postgres` and
//! `redis://localhost:6379`; override with `TEST_DATABASE_ADMIN_URL` / `TEST_REDIS_URL`.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "shared test helpers: not every test file uses every helper, and a panic here is a failed test"
)]

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use http_body_util::BodyExt;
use rust_elearning_backend::config::Config;
use rust_elearning_backend::state::AppState;
use rust_elearning_backend::storage::Storage;
use rust_elearning_backend::{build_app, build_state};
use serde_json::{Value, json};
use tower::ServiceExt;

pub const ADMIN_EMAIL: &str = "admin@elearning.com";
pub const ADMIN_PASSWORD: &str = "Admin#Rahasia2026";

pub struct TestApp {
    pub app: Router,
    pub state: AppState,
    pub db_name: String,
}

#[derive(Debug)]
pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
    pub raw: Vec<u8>,
}

impl Resp {
    pub fn data(&self) -> &Value {
        &self.body["data"]
    }

    pub fn message(&self) -> &str {
        self.body["message"].as_str().unwrap_or_default()
    }

    pub fn set_cookie(&self) -> Option<String> {
        self.headers
            .get(header::SET_COOKIE)
            .map(|v| v.to_str().unwrap().to_string())
    }

    pub fn refresh_cookie(&self) -> Option<String> {
        self.set_cookie()
            .and_then(|c| c.split(';').next().map(str::to_string))
    }
}

pub enum Part<'a> {
    Text(&'a str, String),
    Json(&'a str, Value),
    File(&'a str, &'a str, Vec<u8>),
}

fn admin_url() -> String {
    std::env::var("TEST_DATABASE_ADMIN_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into())
}

impl TestApp {
    pub async fn spawn() -> TestApp {
        Self::with(&[]).await
    }

    pub async fn with(overrides: &[(&str, &str)]) -> TestApp {
        let db_name = format!("elearning_t_{}", uuid::Uuid::new_v4().simple());
        let admin = admin_url();
        let pool = sqlx::PgPool::connect(&admin)
            .await
            .expect("PostgreSQL for tests");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {db_name}")))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        let base = admin.rsplit_once('/').unwrap().0.to_string();

        let mut vars: HashMap<String, String> = HashMap::new();
        vars.insert("DATABASE_URL".into(), format!("{base}/{db_name}"));
        vars.insert("DATABASE_MAX_CONNECTIONS".into(), "5".into());
        vars.insert(
            "REDIS_URL".into(),
            std::env::var("TEST_REDIS_URL").unwrap_or_else(|_| "redis://localhost:6379".into()),
        );
        vars.insert(
            "JWT_SECRET".into(),
            base64::engine::general_purpose::STANDARD.encode([42u8; 32]),
        );
        vars.insert("APP_REFRESH_COOKIE_SECURE".into(), "false".into());
        vars.insert("APP_EXAM_FINALIZER_ENABLED".into(), "false".into());
        for (k, v) in overrides {
            vars.insert(k.to_string(), v.to_string());
        }
        let config = Config::from_lookup(&|name| vars.get(name).cloned()).unwrap();
        let state = build_state(config, Some(Storage::in_memory()))
            .await
            .expect("state");
        let app = build_app(state.clone());
        TestApp {
            app,
            state,
            db_name,
        }
    }

    pub async fn send(&self, req: Request<Body>) -> Resp {
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let raw = response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        Resp {
            status,
            headers,
            body,
            raw,
        }
    }

    pub async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Resp {
        self.call_with(method, path, token, body, &[]).await
    }

    pub async fn call_with(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Resp {
        let mut builder = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .uri(path);
        if let Some(t) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let req = match body {
            Some(b) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        self.send(req).await
    }

    pub async fn get(&self, path: &str, token: &str) -> Resp {
        self.call("GET", path, Some(token), None).await
    }

    pub async fn post(&self, path: &str, token: &str, body: Value) -> Resp {
        self.call("POST", path, Some(token), Some(body)).await
    }

    pub async fn put(&self, path: &str, token: &str, body: Value) -> Resp {
        self.call("PUT", path, Some(token), Some(body)).await
    }

    pub async fn delete(&self, path: &str, token: &str) -> Resp {
        self.call("DELETE", path, Some(token), None).await
    }

    pub async fn multipart(
        &self,
        method: &str,
        path: &str,
        token: &str,
        parts: Vec<Part<'_>>,
    ) -> Resp {
        let boundary = "----elearningtestboundary";
        let mut body: Vec<u8> = Vec::new();
        for part in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            match part {
                Part::Text(name, value) => {
                    body.extend_from_slice(
                        format!(
                            "Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                        )
                        .as_bytes(),
                    );
                }
                Part::Json(name, value) => {
                    body.extend_from_slice(
                        format!(
                            "Content-Disposition: form-data; name=\"{name}\"; filename=\"blob\"\r\nContent-Type: application/json\r\n\r\n{value}\r\n"
                        )
                        .as_bytes(),
                    );
                }
                Part::File(name, file_name, bytes) => {
                    body.extend_from_slice(
                        format!(
                            "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                        )
                        .as_bytes(),
                    );
                    body.extend_from_slice(&bytes);
                    body.extend_from_slice(b"\r\n");
                }
            }
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let req = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(body))
            .unwrap();
        self.send(req).await
    }

    pub async fn login(&self, email: &str, password: &str) -> Resp {
        self.call(
            "POST",
            "/api/v1/auth/login",
            None,
            Some(json!({ "email": email, "password": password })),
        )
        .await
    }

    /// Logs in and, when the account still has an assigned password, sets a new one.
    pub async fn token_for(&self, email: &str, password: &str, new_password: &str) -> String {
        let login = self.login(email, password).await;
        assert_eq!(
            login.status,
            StatusCode::OK,
            "login {email}: {:?}",
            login.body
        );
        let token = login.data()["accessToken"].as_str().unwrap().to_string();
        if login.data()["mustChangePassword"] == json!(true) {
            let changed = self
                .post(
                    "/api/v1/auth/change-password",
                    &token,
                    json!({ "currentPassword": password, "newPassword": new_password }),
                )
                .await;
            assert_eq!(changed.status, StatusCode::OK, "{:?}", changed.body);
            return changed.data()["accessToken"].as_str().unwrap().to_string();
        }
        token
    }

    pub async fn admin(&self) -> String {
        self.token_for(ADMIN_EMAIL, "password", ADMIN_PASSWORD)
            .await
    }

    pub async fn sql(&self, query: &str) {
        sqlx::query(sqlx::AssertSqlSafe(query.to_string()))
            .execute(&self.state.db)
            .await
            .unwrap();
    }
}

/// A school with one classroom, one subject, one teacher (owner) and one student, all signed in.
pub struct School {
    pub admin: String,
    pub classroom_id: i64,
    pub other_classroom_id: i64,
    pub subject_id: i64,
    pub teacher_id: i64,
    pub teacher: String,
    pub other_teacher: String,
    pub student_id: i64,
    pub student: String,
    pub other_student: String,
}

pub async fn school(app: &TestApp) -> School {
    let admin = app.admin().await;
    let teacher = app
        .post("/api/v1/teachers", &admin, json!({ "name": "Bu Sari", "email": "sari@sekolah.id", "nip": "1987001", "password": "Guru#2026" }))
        .await;
    assert_eq!(teacher.status, StatusCode::CREATED, "{:?}", teacher.body);
    let teacher_id = teacher.data()["id"].as_i64().unwrap();
    let other = app
        .post(
            "/api/v1/teachers",
            &admin,
            json!({ "name": "Pak Budi", "email": "budi@sekolah.id", "nip": "1987002" }),
        )
        .await;
    assert_eq!(other.status, StatusCode::CREATED);
    // No password typed: the server generates one and returns it once.
    let other_password = other.data()["temporaryPassword"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(teacher.data().get("temporaryPassword").is_none());
    let classroom = app
        .post("/api/v1/classrooms", &admin, json!({ "name": "X IPA 1", "level": 10, "academicYear": "2026/2027", "homeroomTeacherId": teacher_id }))
        .await;
    assert_eq!(
        classroom.status,
        StatusCode::CREATED,
        "{:?}",
        classroom.body
    );
    let classroom_id = classroom.data()["id"].as_i64().unwrap();
    let other_classroom = app
        .post(
            "/api/v1/classrooms",
            &admin,
            json!({ "name": "X IPS 1", "level": "10", "academicYear": "2026/2027" }),
        )
        .await;
    let other_classroom_id = other_classroom.data()["id"].as_i64().unwrap();
    let subject = app
        .post(
            "/api/v1/subjects",
            &admin,
            json!({ "name": "Matematika", "code": "MTK10", "teacherId": teacher_id }),
        )
        .await;
    assert_eq!(subject.status, StatusCode::CREATED, "{:?}", subject.body);
    let subject_id = subject.data()["id"].as_i64().unwrap();
    let student = app
        .post(
            "/api/v1/students",
            &admin,
            json!({ "name": "Andi", "email": "andi@sekolah.id", "nis": "2026001", "gender": "M", "classroomId": classroom_id.to_string() }),
        )
        .await;
    assert_eq!(student.status, StatusCode::CREATED, "{:?}", student.body);
    let student_id = student.data()["id"].as_i64().unwrap();
    let student_password = student.data()["temporaryPassword"]
        .as_str()
        .unwrap()
        .to_string();
    let other_student = app
        .post(
            "/api/v1/students",
            &admin,
            json!({ "name": "Rina", "email": "rina@sekolah.id", "nis": "2026002", "gender": "F", "classroomId": other_classroom_id }),
        )
        .await;
    assert_eq!(other_student.status, StatusCode::CREATED);
    let other_student_password = other_student.data()["temporaryPassword"]
        .as_str()
        .unwrap()
        .to_string();

    School {
        teacher: app
            .token_for("sari@sekolah.id", "Guru#2026", "GuruBaru#2026")
            .await,
        other_teacher: app
            .token_for("budi@sekolah.id", &other_password, "GuruLain#2026")
            .await,
        student: app
            .token_for("andi@sekolah.id", &student_password, "Siswa#2026")
            .await,
        other_student: app
            .token_for("rina@sekolah.id", &other_student_password, "Siswi#2026")
            .await,
        admin,
        classroom_id,
        other_classroom_id,
        subject_id,
        teacher_id,
        student_id,
    }
}
