//! A small STOMP 1.0–1.2 server: frame parsing and the per-session rules (CONNECT needs a valid access token, SUBSCRIBE is deny-by-default,
//! SEND only to `/app/**`).

use std::collections::HashMap;

use crate::security::principal::{Principal, Role, UserRecord};
use crate::state::AppState;

/// `/topic/exams/<id>/monitor` → the exam id.
fn exam_monitor_id(destination: &str) -> Option<i64> {
    let id = destination
        .strip_prefix("/topic/exams/")?
        .strip_suffix("/monitor")?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

/// `/user/queue/<name>` where the name only uses letters, digits, `_`, `-` and `/`.
fn is_user_queue(destination: &str) -> bool {
    destination
        .strip_prefix("/user/queue/")
        .is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/'))
        })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub command: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('c') => out.push(':'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace(':', "\\c")
}

impl Frame {
    pub fn new(command: &str) -> Self {
        Frame {
            command: command.into(),
            headers: Vec::new(),
            body: String::new(),
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn body(mut self, body: String) -> Self {
        self.body = body;
        self
    }

    /// First value wins, as in STOMP 1.2.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn encode(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.command);
        out.push('\n');
        let connected = self.command == "CONNECTED";
        for (k, v) in &self.headers {
            if connected {
                out.push_str(&format!("{k}:{v}\n"));
            } else {
                out.push_str(&format!("{}:{}\n", escape(k), escape(v)));
            }
        }
        out.push('\n');
        out.push_str(&self.body);
        out.push('\0');
        out
    }
}

/// Accumulates incoming text and yields complete frames; bare EOLs are heart-beats.
#[derive(Default)]
pub struct FrameDecoder {
    buffer: String,
}

impl FrameDecoder {
    pub fn push(&mut self, data: &str) -> Vec<Frame> {
        self.buffer.push_str(data);
        let mut frames = Vec::new();
        loop {
            let trimmed = self.buffer.trim_start_matches(['\n', '\r']).len();
            let start = self.buffer.len() - trimmed;
            if start > 0 {
                self.buffer.drain(..start);
            }
            let Some(end) = self.buffer.find('\0') else {
                break;
            };
            let raw: String = self.buffer.drain(..=end).collect();
            if let Some(frame) = parse(&raw[..raw.len() - 1]) {
                frames.push(frame);
            }
        }
        frames
    }
}

fn parse(raw: &str) -> Option<Frame> {
    let (head, body) = match raw.find("\n\n") {
        Some(i) => (&raw[..i], &raw[i + 2..]),
        None => match raw.find("\r\n\r\n") {
            Some(i) => (&raw[..i], &raw[i + 4..]),
            None => (raw, ""),
        },
    };
    let mut lines = head.lines();
    let command = lines.next()?.trim().to_string();
    if command.is_empty() {
        return None;
    }
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((unescape(k), unescape(v.trim_end_matches('\r'))));
        }
    }
    Some(Frame {
        command,
        headers,
        body: body.to_string(),
    })
}

/// What the session should do after handling a client frame.
pub enum Outcome {
    Reply(Vec<Frame>),
    /// Send the frames, then close the connection.
    Close(Vec<Frame>),
}

#[derive(Default)]
pub struct Session {
    pub user: Option<Principal>,
    /// subscription id → destination
    pub subscriptions: HashMap<String, String>,
}

fn error_frame(message: &str) -> Frame {
    Frame::new("ERROR")
        .header("message", message)
        .header("content-length", "0")
}

impl Session {
    pub async fn handle(&mut self, state: &AppState, frame: Frame) -> Outcome {
        match frame.command.as_str() {
            "CONNECT" | "STOMP" => match authenticate(state, &frame).await {
                Ok(principal) => {
                    let connected = Frame::new("CONNECTED")
                        .header("version", negotiate_version(frame.get("accept-version")))
                        .header("heart-beat", "0,0")
                        .header("user-name", &principal.email);
                    self.user = Some(principal);
                    Outcome::Reply(vec![connected])
                }
                Err(message) => {
                    tracing::warn!("WebSocket CONNECT rejected: {message}");
                    Outcome::Close(vec![error_frame(message)])
                }
            },
            "SUBSCRIBE" => {
                let Some(user) = &self.user else {
                    return Outcome::Close(vec![error_frame("Authentication required")]);
                };
                let destination = frame.get("destination").unwrap_or("").to_string();
                if !authorize_subscribe(state, user, &destination).await {
                    tracing::warn!(
                        "Forbidden WebSocket destination '{destination}' requested by user id {}",
                        user.id
                    );
                    return Outcome::Close(vec![error_frame("Forbidden destination")]);
                }
                let id = frame.get("id").unwrap_or("").to_string();
                self.subscriptions.insert(id, destination);
                Outcome::Reply(receipt(&frame))
            }
            "UNSUBSCRIBE" => {
                if let Some(id) = frame.get("id") {
                    self.subscriptions.remove(id);
                }
                Outcome::Reply(receipt(&frame))
            }
            "SEND" => {
                let Some(user) = &self.user else {
                    return Outcome::Close(vec![error_frame("Authentication required")]);
                };
                let destination = frame.get("destination").unwrap_or("");
                if !destination.starts_with("/app/") {
                    tracing::warn!(
                        "Forbidden WebSocket destination '{destination}' requested by user id {}",
                        user.id
                    );
                    return Outcome::Close(vec![error_frame("Forbidden destination")]);
                }
                // No application handlers are registered.
                Outcome::Reply(receipt(&frame))
            }
            "DISCONNECT" => Outcome::Close(receipt(&frame)),
            _ => Outcome::Reply(Vec::new()),
        }
    }

    /// MESSAGE frames for every subscription to this destination.
    pub fn deliver(&self, destination: &str, body: &str) -> Vec<Frame> {
        self.subscriptions
            .iter()
            .filter(|(_, d)| d.as_str() == destination)
            .map(|(id, d)| {
                Frame::new("MESSAGE")
                    .header("destination", d)
                    .header("content-type", "application/json")
                    .header("subscription", id)
                    .header("message-id", &uuid::Uuid::new_v4().to_string())
                    .header("content-length", &body.len().to_string())
                    .body(body.to_string())
            })
            .collect()
    }
}

fn receipt(frame: &Frame) -> Vec<Frame> {
    frame
        .get("receipt")
        .map(|r| vec![Frame::new("RECEIPT").header("receipt-id", r)])
        .unwrap_or_default()
}

fn negotiate_version(accept: Option<&str>) -> &'static str {
    let accepted: Vec<&str> = accept.unwrap_or("1.0").split(',').map(str::trim).collect();
    if accepted.contains(&"1.2") {
        "1.2"
    } else if accepted.contains(&"1.1") {
        "1.1"
    } else {
        "1.0"
    }
}

async fn authenticate(state: &AppState, frame: &Frame) -> Result<Principal, &'static str> {
    let header = frame
        .get("Authorization")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| frame.get("token").filter(|v| !v.trim().is_empty()))
        .ok_or("Authentication token required for WebSocket connection")?;
    let token = header.strip_prefix("Bearer ").unwrap_or(header);
    let claims = state
        .jwt
        .parse_access(token)
        .ok_or("Invalid or expired WebSocket authentication token")?;
    let user = UserRecord::find_by_id(&state.db, claims.user_id().unwrap_or_default())
        .await
        .map_err(|_| "User no longer exists")?
        .ok_or("User no longer exists")?;
    if !user.is_active {
        return Err("Account is inactive");
    }
    Ok(user.principal(claims.impersonator()))
}

async fn authorize_subscribe(state: &AppState, user: &Principal, destination: &str) -> bool {
    // Deny-by-default; pattern subscriptions are rejected.
    if destination.is_empty() || destination.contains(['*', '{', '?']) {
        return false;
    }
    if let Some(exam_id) = exam_monitor_id(destination) {
        if user.has_role(Role::Admin) {
            return true;
        }
        if !user.has_role(Role::Teacher) {
            return false;
        }
        return sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM examinations e JOIN teachers t ON t.id = e.teacher_id \
             WHERE e.id = $1 AND t.user_id = $2)",
        )
        .bind(exam_id)
        .bind(user.id)
        .fetch_one(&state.db)
        .await
        .unwrap_or(false);
    }
    is_user_queue(destination)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_subscription_destinations() {
        assert_eq!(exam_monitor_id("/topic/exams/42/monitor"), Some(42));
        assert_eq!(exam_monitor_id("/topic/exams//monitor"), None);
        assert_eq!(exam_monitor_id("/topic/exams/4a/monitor"), None);
        assert_eq!(exam_monitor_id("/topic/exams/-1/monitor"), None);
        assert_eq!(exam_monitor_id("/topic/exams/1/monitor/extra"), None);
        assert_eq!(
            exam_monitor_id("/topic/exams/99999999999999999999/monitor"),
            None
        );
        assert!(is_user_queue("/user/queue/errors"));
        assert!(is_user_queue("/user/queue/exam_1/updates-2"));
        assert!(!is_user_queue("/user/queue/"));
        assert!(!is_user_queue("/user/queue/a b"));
        assert!(!is_user_queue("/user/queue/a.b"));
        assert!(!is_user_queue("/topic/exams/1/monitor"));
    }

    use super::*;

    #[test]
    fn decodes_frames_split_across_messages_and_heartbeats() {
        let mut decoder = FrameDecoder::default();
        assert!(decoder.push("\n").is_empty());
        assert!(
            decoder
                .push("CONNECT\naccept-version:1.2,1.1\nAuthorization:Bearer abc")
                .is_empty()
        );
        let frames = decoder.push("\nheart-beat:4000,4000\n\n\0SUBSCRIBE\nid:sub-0\ndestination:/topic/exams/1/monitor\n\n\0");
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].command, "CONNECT");
        assert_eq!(frames[0].get("Authorization"), Some("Bearer abc"));
        assert_eq!(frames[1].get("destination"), Some("/topic/exams/1/monitor"));
    }

    #[test]
    fn encodes_frames_with_escaped_headers() {
        let frame = Frame::new("MESSAGE")
            .header("destination", "/topic/a:b")
            .body("{}".into());
        assert_eq!(frame.encode(), "MESSAGE\ndestination:/topic/a\\cb\n\n{}\0");
        assert_eq!(negotiate_version(Some("1.0,1.1,1.2")), "1.2");
        assert_eq!(negotiate_version(None), "1.0");
    }

    #[test]
    fn delivers_only_to_matching_subscriptions() {
        let mut session = Session::default();
        session
            .subscriptions
            .insert("sub-0".into(), "/topic/exams/1/monitor".into());
        assert_eq!(session.deliver("/topic/exams/1/monitor", "{}").len(), 1);
        assert!(session.deliver("/topic/exams/2/monitor", "{}").is_empty());
    }
}
