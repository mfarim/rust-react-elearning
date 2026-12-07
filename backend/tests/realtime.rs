//! Live exam monitor over SockJS + STOMP, the way the frontend's `new SockJS('/ws')` uses it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a panic is a failed test"
)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use chrono::Local;
use common::*;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve(app: &TestApp) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.app.clone();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    addr
}

async fn next_text(socket: &mut Socket) -> String {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("message in time")
            .unwrap()
            .unwrap();
        if let Message::Text(t) = msg
            && t.as_str() != "h"
        {
            return t.to_string();
        }
    }
}

/// Decodes a SockJS `a[...]` frame into its STOMP frames.
fn frames(sockjs: &str) -> Vec<String> {
    assert!(sockjs.starts_with('a'), "unexpected SockJS frame: {sockjs}");
    serde_json::from_str::<Vec<String>>(&sockjs[1..]).unwrap()
}

async fn send(socket: &mut Socket, stomp: &str) {
    let payload = serde_json::to_string(&vec![stomp]).unwrap();
    socket.send(Message::Text(payload.into())).await.unwrap();
}

async fn connect(addr: SocketAddr, token: &str) -> Socket {
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/123/abcdef/websocket"))
            .await
            .unwrap();
    assert_eq!(next_text(&mut socket).await, "o");
    send(&mut socket, &format!("CONNECT\naccept-version:1.2,1.1,1.0\nheart-beat:4000,4000\nAuthorization:Bearer {token}\n\n\0")).await;
    let connected = frames(&next_text(&mut socket).await);
    assert!(
        connected[0].starts_with("CONNECTED\nversion:1.2\nheart-beat:0,0"),
        "{connected:?}"
    );
    socket
}

#[tokio::test]
async fn teacher_monitor_receives_exam_events() {
    let app = TestApp::spawn().await;
    let s = school(&app).await;
    let now = Local::now().naive_local();
    let fmt = |d: chrono::NaiveDateTime| d.format("%Y-%m-%dT%H:%M").to_string();
    let exam = app
        .post(
            "/api/v1/exams",
            &s.teacher,
            json!({ "subjectId": s.subject_id, "classroomId": s.classroom_id, "title": "Live", "startAt": fmt(now - chrono::Duration::minutes(5)),
                    "endAt": fmt(now + chrono::Duration::minutes(90)), "status": "published" }),
        )
        .await;
    let exam_id = exam.data()["id"].as_i64().unwrap();
    let q = app
        .post(&format!("/api/v1/exams/{exam_id}/questions"), &s.teacher,
              json!({ "examinationId": exam_id, "questionText": "?", "questionType": "multiple_choice", "options": ["a", "b"], "correctAnswer": "a" }))
        .await
        .data()["id"]
        .as_i64()
        .unwrap();

    let addr = serve(&app).await;
    let info: Value = reqwest::get(format!("http://{addr}/ws/info"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["websocket"], true);

    let mut teacher = connect(addr, &s.teacher).await;
    send(
        &mut teacher,
        &format!("SUBSCRIBE\nid:sub-0\ndestination:/topic/exams/{exam_id}/monitor\n\n\0"),
    )
    .await;

    // Another teacher may not watch this exam.
    let mut intruder = connect(addr, &s.other_teacher).await;
    send(
        &mut intruder,
        &format!("SUBSCRIBE\nid:sub-0\ndestination:/topic/exams/{exam_id}/monitor\n\n\0"),
    )
    .await;
    let denied = frames(&next_text(&mut intruder).await);
    assert!(
        denied[0].starts_with("ERROR\nmessage:Forbidden destination"),
        "{denied:?}"
    );
    // Wildcards are rejected too.
    let mut wildcard = connect(addr, &s.admin).await;
    send(
        &mut wildcard,
        "SUBSCRIBE\nid:sub-1\ndestination:/topic/exams/*/monitor\n\n\0",
    )
    .await;
    assert!(frames(&next_text(&mut wildcard).await)[0].starts_with("ERROR"));

    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = app
        .post(
            &format!("/api/v1/exams/{exam_id}/start"),
            &s.student,
            json!({}),
        )
        .await;
    let attempt = started.data()["attemptId"].as_i64().unwrap();
    let joined = frames(&next_text(&mut teacher).await);
    let (head, body) = joined[0].split_once("\n\n").unwrap();
    assert!(
        head.starts_with("MESSAGE\n")
            && head.contains(&format!("destination:/topic/exams/{exam_id}/monitor"))
            && head.contains("subscription:sub-0")
    );
    let event: Value = serde_json::from_str(body.trim_end_matches('\0')).unwrap();
    assert_eq!(event["eventType"], "STUDENT_JOINED");
    assert_eq!(
        event["data"],
        json!({ "attemptId": attempt, "studentId": s.student_id, "studentName": "Andi", "status": "in_progress" })
    );
    assert!(event["timestamp"].as_i64().unwrap() > 0);

    app.post(
        &format!("/api/v1/exams/attempts/{attempt}/answer"),
        &s.student,
        json!({ "questionId": q, "answerText": "a" }),
    )
    .await;
    let saved: Value = {
        let f = frames(&next_text(&mut teacher).await);
        serde_json::from_str(f[0].split_once("\n\n").unwrap().1.trim_end_matches('\0')).unwrap()
    };
    assert_eq!(saved["eventType"], "ANSWER_SAVED");
    assert_eq!(saved["data"]["answeredCount"], 1);

    app.post(
        &format!("/api/v1/exams/attempts/{attempt}/violation"),
        &s.student,
        json!({ "reason": "Keluar layar penuh" }),
    )
    .await;
    let violation: Value = {
        let f = frames(&next_text(&mut teacher).await);
        serde_json::from_str(f[0].split_once("\n\n").unwrap().1.trim_end_matches('\0')).unwrap()
    };
    assert_eq!(violation["eventType"], "VIOLATION_REPORTED");
    assert_eq!(violation["data"]["reason"], "Keluar layar penuh");

    app.post(
        &format!("/api/v1/exams/attempts/{attempt}/submit"),
        &s.student,
        json!({}),
    )
    .await;
    let submitted: Value = {
        let f = frames(&next_text(&mut teacher).await);
        serde_json::from_str(f[0].split_once("\n\n").unwrap().1.trim_end_matches('\0')).unwrap()
    };
    assert_eq!(submitted["eventType"], "EXAM_SUBMITTED");
    assert_eq!(submitted["data"]["score"], 100);
    assert_eq!(submitted["data"]["status"], "completed");
}

#[tokio::test]
async fn connect_requires_a_valid_token() {
    let app = TestApp::spawn().await;
    let addr = serve(&app).await;
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/1/x/websocket"))
        .await
        .unwrap();
    assert_eq!(next_text(&mut socket).await, "o");
    send(&mut socket, "CONNECT\naccept-version:1.2\n\n\0").await;
    let error = frames(&next_text(&mut socket).await);
    assert!(
        error[0]
            .starts_with("ERROR\nmessage:Authentication token required for WebSocket connection"),
        "{error:?}"
    );

    // Raw STOMP over WebSocket at /ws works as well.
    let admin = app.admin().await;
    let (mut raw, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .unwrap();
    raw.send(Message::Text(
        format!("CONNECT\naccept-version:1.1\nAuthorization:Bearer {admin}\n\n\0").into(),
    ))
    .await
    .unwrap();
    let reply = next_text(&mut raw).await;
    assert!(reply.starts_with("CONNECTED\nversion:1.1"), "{reply}");
    let plain = reqwest::get(format!("http://{addr}/ws"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(plain, "Welcome to SockJS!\n");
}

#[tokio::test]
async fn redis_mode_relays_events_between_instances() {
    let one = TestApp::with(&[
        ("APP_REALTIME_MODE", "redis"),
        ("APP_RATE_LIMIT_STORE", "redis"),
    ])
    .await;
    let two = TestApp::with(&[("APP_REALTIME_MODE", "redis")]).await;
    let mut receiver = two.state.broker.subscribe();
    tokio::time::sleep(Duration::from_millis(500)).await; // let the listener subscribe
    one.state
        .broker
        .broadcast_exam_event(4242, "ANSWER_SAVED", json!({ "attemptId": 9 }))
        .await;
    let envelope = loop {
        let e = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        if e.destination == "/topic/exams/4242/monitor" {
            break e;
        }
    };
    assert_eq!(envelope.message["data"]["attemptId"], 9);

    // Shared rate-limit counters live in Redis under rate:<key>.
    let key = format!("test:{}", uuid::Uuid::new_v4());
    for _ in 0..2 {
        assert!(
            one.state
                .limiter
                .try_acquire(
                    &key,
                    2,
                    rust_elearning_backend::security::rate_limit::WINDOW
                )
                .await
        );
    }
    assert!(
        !one.state
            .limiter
            .try_acquire(
                &key,
                2,
                rust_elearning_backend::security::rate_limit::WINDOW
            )
            .await
    );
}
