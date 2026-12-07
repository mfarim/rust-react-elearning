//! `/ws` endpoints: SockJS (what the frontend's `new SockJS('/ws')` uses, WebSocket transport) and
//! raw STOMP over WebSocket, both allowed for the origins in `APP_CORS_ALLOWED_ORIGINS`.

use std::time::Duration;

use axum::Json;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use crate::realtime::stomp::{Frame, FrameDecoder, Outcome, Session};
use crate::state::AppState;

const SOCKJS_HEARTBEAT: Duration = Duration::from_secs(25);

/// Ant-style origin patterns (`https://*.example.com`) plus same-origin requests.
fn origin_allowed(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let origin_host = origin.split("://").nth(1).unwrap_or(origin);
    if !host.is_empty() && origin_host.eq_ignore_ascii_case(host) {
        return true;
    }
    state
        .config
        .cors_allowed_origins
        .iter()
        .any(|pattern| wildcard_match(pattern, origin))
}

pub fn wildcard_match(pattern: &str, value: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern.eq_ignore_ascii_case(value);
    }
    let value_lower = value.to_ascii_lowercase();
    let mut rest = value_lower.as_str();
    for (i, part) in parts.iter().enumerate() {
        let part = part.to_ascii_lowercase();
        if i == 0 {
            if !rest.starts_with(&part) {
                return false;
            }
            rest = &rest[part.len()..];
        } else if i == parts.len() - 1 {
            return rest.ends_with(&part);
        } else if let Some(pos) = rest.find(&part) {
            rest = &rest[pos + part.len()..];
        } else {
            return false;
        }
    }
    true
}

/// `GET /ws/info`: SockJS capabilities.
pub async fn sockjs_info() -> Response {
    let entropy: u32 = rand_u32();
    (
        [(header::CACHE_CONTROL, "no-store, no-cache, must-revalidate, max-age=0")],
        Json(json!({ "entropy": entropy, "origins": ["*:*"], "cookie_needed": false, "websocket": true })),
    )
        .into_response()
}

fn rand_u32() -> u32 {
    let id = uuid::Uuid::new_v4();
    let bytes = id.as_bytes();
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// `GET /ws`: raw STOMP over WebSocket, or the SockJS greeting for plain GETs.
pub async fn raw_endpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let Ok(upgrade) = upgrade else {
        return (
            [(header::CONTENT_TYPE, "text/plain;charset=UTF-8")],
            "Welcome to SockJS!\n",
        )
            .into_response();
    };
    if !origin_allowed(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .protocols(["v12.stomp", "v11.stomp", "v10.stomp"])
        .on_upgrade(move |socket| run_session(state, socket, false))
}

/// `GET /ws/{server}/{session}/websocket`: SockJS WebSocket transport.
pub async fn sockjs_websocket(
    State(state): State<AppState>,
    Path((_server, _session)): Path<(String, String)>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let Ok(upgrade) = upgrade else {
        return (
            StatusCode::BAD_REQUEST,
            "Can \"Upgrade\" only to \"WebSocket\".",
        )
            .into_response();
    };
    if !origin_allowed(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade.on_upgrade(move |socket| run_session(state, socket, true))
}

fn sockjs_payloads(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<String>>(text)
        .or_else(|_| serde_json::from_str::<String>(text).map(|s| vec![s]))
        .unwrap_or_default()
}

fn encode_out(frames: &[Frame], sockjs: bool) -> Option<Message> {
    if frames.is_empty() {
        return None;
    }
    let encoded: Vec<String> = frames.iter().map(Frame::encode).collect();
    if sockjs {
        Some(Message::Text(
            format!("a{}", serde_json::to_string(&encoded).unwrap_or_default()).into(),
        ))
    } else {
        Some(Message::Text(encoded.concat().into()))
    }
}

async fn run_session(state: AppState, socket: WebSocket, sockjs: bool) {
    let (mut sink, mut stream) = socket.split();
    let mut events = state.broker.subscribe();
    let mut session = Session::default();
    let mut decoder = FrameDecoder::default();
    if sockjs && sink.send(Message::Text("o".into())).await.is_err() {
        return;
    }
    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + SOCKJS_HEARTBEAT,
        SOCKJS_HEARTBEAT,
    );

    loop {
        tokio::select! {
            incoming = stream.next() => {
                let text = match incoming {
                    Some(Ok(Message::Text(t))) => t.to_string(),
                    Some(Ok(Message::Binary(b))) if !sockjs => String::from_utf8_lossy(&b).to_string(),
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Binary(_))) => continue,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                };
                let payloads = if sockjs { sockjs_payloads(&text) } else { vec![text] };
                for payload in payloads {
                    for frame in decoder.push(&payload) {
                        match session.handle(&state, frame).await {
                            Outcome::Reply(frames) => {
                                if let Some(msg) = encode_out(&frames, sockjs)
                                    && sink.send(msg).await.is_err() { return; }
                            }
                            Outcome::Close(frames) => {
                                if let Some(msg) = encode_out(&frames, sockjs) {
                                    let _ = sink.send(msg).await;
                                }
                                if sockjs {
                                    let _ = sink.send(Message::Text("c[1002,\"Session closed\"]".into())).await;
                                }
                                let _ = sink.send(Message::Close(Some(CloseFrame { code: 1000, reason: "".into() }))).await;
                                return;
                            }
                        }
                    }
                }
            }
            event = events.recv() => {
                match event {
                    Ok(envelope) => {
                        if session.subscriptions.is_empty() { continue; }
                        let body = envelope.message.to_string();
                        let frames = session.deliver(&envelope.destination, &body);
                        if let Some(msg) = encode_out(&frames, sockjs)
                            && sink.send(msg).await.is_err() { break; }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        tracing::warn!("WebSocket session lagged behind, {skipped} exam events skipped");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
            _ = heartbeat.tick(), if sockjs => {
                if sink.send(Message::Text("h".into())).await.is_err() { break; }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_origin_patterns() {
        assert!(wildcard_match(
            "https://*.mfarim.com",
            "https://rust-elearning.mfarim.com"
        ));
        assert!(wildcard_match(
            "http://localhost:5173",
            "http://localhost:5173"
        ));
        assert!(!wildcard_match("http://localhost:5173", "http://evil.test"));
        assert!(wildcard_match("*", "http://anything"));
    }

    #[test]
    fn reads_sockjs_client_messages() {
        assert_eq!(
            sockjs_payloads("[\"CONNECT\\n\\n\\u0000\"]"),
            vec!["CONNECT\n\n\0".to_string()]
        );
        assert_eq!(sockjs_payloads("\"x\""), vec!["x".to_string()]);
        assert!(sockjs_payloads("").is_empty());
    }
}
