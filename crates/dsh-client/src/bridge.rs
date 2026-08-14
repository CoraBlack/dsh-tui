//! Minimal loopback HTTP/1.1 client for the wrapper `tui-bridge` channel.
//!
//! The bridge plugin (configs/tui-bridge.mjs) answers approval requests over
//! a loopback HTTP server; this module posts the human's decision, lists and
//! reads sessions, and resumes them — std TcpStream only, no external deps.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use thiserror::Error;

use dsh_wire::types::SessionEvent;

/// Errors from the bridge channel.
#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("bridge i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// The bridge answered with a non-2xx status.
    #[error("bridge answered {status}: {body}")]
    Http { status: u16, body: String },
    #[error("bridge response was not valid HTTP: {0}")]
    Malformed(String),
}

/// One JSON POST to `path` on the loopback bridge, returning the status code
/// and response body. `Connection: close` keeps the response framing trivial.
pub fn post_json(
    port: u16,
    path: &str,
    body: &str,
    timeout: Duration,
) -> Result<(u16, String), BridgeError> {
    let addr = format!("127.0.0.1:{port}");
    let mut stream = TcpStream::connect(&addr)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes())?;
    read_http_response(stream)
}

/// One JSON GET to `path` on the loopback bridge, returning the status code
/// and response body.
pub fn get_json(port: u16, path: &str, timeout: Duration) -> Result<(u16, String), BridgeError> {
    let addr = format!("127.0.0.1:{port}");
    let mut stream = TcpStream::connect(&addr)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes())?;
    read_http_response(stream)
}

fn read_http_response(stream: TcpStream) -> Result<(u16, String), BridgeError> {
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    if reader.read_line(&mut status_line)? == 0 {
        return Err(BridgeError::Malformed("empty status line".into()));
    }
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    let status: u16 = parts
        .next()
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| BridgeError::Malformed(format!("bad status line: {status_line:?}")))?;
    if !version.starts_with("HTTP/") {
        return Err(BridgeError::Malformed(format!("not HTTP: {status_line:?}")));
    }
    // Consume headers; detect chunked framing for body decoding.
    let mut chunked = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(BridgeError::Malformed("headers ended early".into()));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if line.to_ascii_lowercase().starts_with("transfer-encoding:")
            && line.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let mut response_body = String::new();
    if chunked {
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line)? == 0 {
                return Err(BridgeError::Malformed("chunked body ended early".into()));
            }
            let size = usize::from_str_radix(size_line.trim(), 16)
                .map_err(|_| BridgeError::Malformed(format!("bad chunk size: {size_line:?}")))?;
            if size == 0 {
                break;
            }
            let mut chunk = vec![0u8; size];
            reader.read_exact(&mut chunk)?;
            response_body.push_str(&String::from_utf8_lossy(&chunk));
            // The chunk's trailing CRLF.
            let mut trailer = [0u8; 2];
            reader.read_exact(&mut trailer)?;
        }
    } else {
        reader.read_to_string(&mut response_body)?;
    }
    Ok((status, response_body))
}

/// Answers one approval request with `allow`/`reject`.
pub fn answer_approval(
    port: u16,
    interaction_id: &str,
    allow: bool,
    timeout: Duration,
) -> Result<(), BridgeError> {
    let body = json!({
        "interactionId": interaction_id,
        "decision": if allow { "allow" } else { "reject" },
    })
    .to_string();
    let (status, response_body) = post_json(port, "/", &body, timeout)?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(BridgeError::Http {
            status,
            body: response_body,
        })
    }
}

/// One session in the bridge's `GET /sessions` listing.
#[derive(Debug, Clone, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    #[serde(rename = "createdAt")]
    pub created_at: u64,
    pub live: bool,
    pub persisted: bool,
    /// Folded title; `null` when the log has no title event.
    pub title: Option<String>,
}

/// `GET /sessions` response envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct SessionListResponse {
    pub sessions: Vec<SessionSummary>,
}

/// `GET /session/{id}` response envelope: the complete raw event log.
#[derive(Debug, Clone, Deserialize)]
pub struct SessionLogResponse {
    #[allow(dead_code)]
    pub session: serde_json::Value,
    pub events: Vec<SessionEvent>,
}

/// Lists sessions (newest-first) with folded titles through the bridge.
pub fn list_sessions(port: u16, timeout: Duration) -> Result<SessionListResponse, BridgeError> {
    let (status, body) = get_json(port, "/sessions", timeout)?;
    if !(200..300).contains(&status) {
        return Err(BridgeError::Http { status, body });
    }
    serde_json::from_str(&body).map_err(|e| BridgeError::Malformed(e.to_string()))
}

/// Reads one session's complete raw event log through the bridge.
pub fn read_session_log(
    port: u16,
    session_id: &str,
    timeout: Duration,
) -> Result<SessionLogResponse, BridgeError> {
    let path = format!("/session/{}", urlencode(session_id));
    let (status, body) = get_json(port, &path, timeout)?;
    if !(200..300).contains(&status) {
        return Err(BridgeError::Http { status, body });
    }
    serde_json::from_str(&body).map_err(|e| BridgeError::Malformed(e.to_string()))
}

/// Percent-encodes a session id path segment (ids are `tui-<ms>-<n>`, safe,
/// but the encoder keeps the client total against future id shapes).
fn urlencode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// One selectable answer option in a user question.
#[derive(Debug, Clone, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// One question awaiting the human's answer.
#[derive(Debug, Clone, Deserialize)]
pub struct QuestionItem {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub header: Option<String>,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
}

/// One pending ask-user interaction, keyed by the bridge's `askId`.
#[derive(Debug, Clone, Deserialize)]
pub struct PendingQuestion {
    #[serde(rename = "askId")]
    pub ask_id: String,
    pub questions: Vec<QuestionItem>,
}

/// `GET /questions` response envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct PendingQuestionsResponse {
    pub pending: Vec<PendingQuestion>,
}

/// Polls the bridge for pending user questions.
pub fn get_pending_questions(
    port: u16,
    timeout: Duration,
) -> Result<PendingQuestionsResponse, BridgeError> {
    let (status, body) = get_json(port, "/questions", timeout)?;
    if !(200..300).contains(&status) {
        return Err(BridgeError::Http { status, body });
    }
    serde_json::from_str(&body).map_err(|e| BridgeError::Malformed(e.to_string()))
}

/// Answers one pending user question; `selected` are the chosen option
/// labels, `custom` optional free text.
pub fn answer_question(
    port: u16,
    ask_id: &str,
    answers: &[(String, Vec<String>, Option<String>)],
    timeout: Duration,
) -> Result<(), BridgeError> {
    let body = json!({
        "askId": ask_id,
        "answers": answers.iter().map(|(id, selected, custom)| {
            let mut entry = serde_json::Map::new();
            entry.insert("id".into(), json!(id));
            entry.insert("selected".into(), json!(selected));
            if let Some(text) = custom {
                entry.insert("custom".into(), json!(text));
            }
            serde_json::Value::Object(entry)
        }).collect::<Vec<_>>(),
    })
    .to_string();
    let (status, response_body) = post_json(port, "/answer-question", &body, timeout)?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(BridgeError::Http {
            status,
            body: response_body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn scripted_server(response: &'static [u8]) -> (u16, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = String::new();
                let mut buf = [0u8; 1024];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            request.push_str(&String::from_utf8_lossy(&buf[..n]));
                            if request.contains("\r\n\r\n") {
                                let _ = stream.write_all(response);
                                break;
                            }
                        }
                    }
                }
                let _ = tx.send(request);
            }
        });
        (port, rx)
    }

    #[test]
    fn posts_json_with_headers_and_parses_200() {
        let (port, rx) = scripted_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        let (status, body) = post_json(
            port,
            "/",
            r#"{"interactionId":"i1","decision":"allow"}"#,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "ok");
        let request = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("POST / HTTP/1.1\r\n"), "{request:?}");
        assert!(
            request.contains("Content-Type: application/json"),
            "{request:?}"
        );
        assert!(request.contains("Connection: close"), "{request:?}");
        assert!(
            request.contains(&format!(
                "Content-Length: {}\r\n",
                r#"{"interactionId":"i1","decision":"allow"}"#.len()
            )),
            "{request:?}"
        );
        assert!(
            request.ends_with("\r\n\r\n{\"interactionId\":\"i1\",\"decision\":\"allow\"}"),
            "{request:?}"
        );
    }

    #[test]
    fn answer_approval_succeeds_on_2xx() {
        let (port, _rx) = scripted_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        answer_approval(port, "i1", true, Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn answer_approval_surfaces_non_2xx() {
        let (port, _rx) = scripted_server(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 15\r\n\r\nunknown interaction",
        );
        let err = answer_approval(port, "ghost", true, Duration::from_secs(5)).unwrap_err();
        match err {
            BridgeError::Http { status, body } => {
                assert_eq!(status, 404);
                assert_eq!(body, "unknown interaction");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn malformed_response_is_rejected() {
        let (port, _rx) = scripted_server(b"garbage\r\n\r\n");
        let err = post_json(port, "/", "{}", Duration::from_secs(5)).unwrap_err();
        assert!(matches!(err, BridgeError::Malformed(_)), "{err:?}");
    }

    #[test]
    fn connection_refused_is_an_io_error() {
        // A port with no listener: bind, read the port, drop the listener.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let err = post_json(port, "/", "{}", Duration::from_secs(2)).unwrap_err();
        assert!(matches!(err, BridgeError::Io(_)), "{err:?}");
    }

    #[test]
    fn get_json_issues_a_get_and_reads_the_body() {
        let body = br#"{"sessions":[{"id":"s1","createdAt":1,"live":false,"persisted":true,"title":"hi"}]}"#;
        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let mut raw = response.into_bytes();
        raw.extend_from_slice(body);
        let (port, rx) = scripted_server(Box::leak(raw.into_boxed_slice()));
        let (status, body) = get_json(port, "/sessions", Duration::from_secs(5)).unwrap();
        assert_eq!(status, 200);
        let parsed: SessionListResponse = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed.sessions.len(), 1);
        assert_eq!(parsed.sessions[0].id, "s1");
        assert_eq!(parsed.sessions[0].title.as_deref(), Some("hi"));
        let request = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            request.starts_with("GET /sessions HTTP/1.1\r\n"),
            "{request:?}"
        );
    }

    #[test]
    fn list_sessions_surfaces_non_2xx() {
        let (port, _rx) = scripted_server(b"HTTP/1.1 500 Boom\r\nContent-Length: 4\r\n\r\noops");
        let err = list_sessions(port, Duration::from_secs(5)).unwrap_err();
        match err {
            BridgeError::Http { status, body } => {
                assert_eq!(status, 500);
                assert_eq!(body, "oops");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn read_session_log_parses_raw_events() {
        let body = br#"{"session":{"id":"s1","version":0,"createdAt":1},"events":[{"type":"turn/start","seq":0,"time":1,"data":{"turn":1}}]}"#;
        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let mut raw = response.into_bytes();
        raw.extend_from_slice(body);
        let (port, _rx) = scripted_server(Box::leak(raw.into_boxed_slice()));
        let log = read_session_log(port, "s1", Duration::from_secs(5)).unwrap();
        assert_eq!(log.events.len(), 1);
        assert_eq!(log.events[0].kind, "turn/start");
    }

    #[test]
    fn chunked_responses_are_decoded() {
        // "hello" = 5 (0x5), " world" = 6 (0x6), then the 0 terminator.
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let (port, _rx) = scripted_server(raw);
        let (status, body) = get_json(port, "/sessions", Duration::from_secs(5)).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "hello world");
    }

    #[test]
    fn get_pending_questions_parses_the_envelope() {
        let body = br#"{"pending":[{"askId":"tui-q-1","questions":[{"id":"q1","question":"Which?","options":[{"label":"a"},{"label":"b"}],"multiSelect":true}]}]}"#;
        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let mut raw = response.into_bytes();
        raw.extend_from_slice(body);
        let (port, _rx) = scripted_server(Box::leak(raw.into_boxed_slice()));
        let parsed = get_pending_questions(port, Duration::from_secs(5)).unwrap();
        assert_eq!(parsed.pending.len(), 1);
        let q = &parsed.pending[0];
        assert_eq!(q.ask_id, "tui-q-1");
        assert_eq!(q.questions[0].id, "q1");
        assert_eq!(q.questions[0].options.len(), 2);
        assert!(q.questions[0].multi_select);
    }

    #[test]
    fn answer_question_posts_answers_and_checks_status() {
        let body = br#"{"askId":"tui-q-1","answers":[{"id":"q1","selected":["b"],"custom":"x"}]}"#;
        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let mut raw = response.into_bytes();
        raw.extend_from_slice(body);
        let (port, rx) = scripted_server(Box::leak(raw.into_boxed_slice()));
        answer_question(
            port,
            "tui-q-1",
            &[("q1".into(), vec!["b".into()], Some("x".into()))],
            Duration::from_secs(5),
        )
        .unwrap();
        let request = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            request.contains("POST /answer-question HTTP/1.1"),
            "{request:?}"
        );
        assert!(request.contains(r#""askId":"tui-q-1""#), "{request:?}");
    }

    #[test]
    fn answer_question_surfaces_non_2xx() {
        let (port, _rx) = scripted_server(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 16\r\n\r\nunknown question",
        );
        let err = answer_question(
            port,
            "ghost",
            &[("q1".into(), vec![], None)],
            Duration::from_secs(5),
        )
        .unwrap_err();
        match err {
            BridgeError::Http { status, body } => {
                assert_eq!(status, 404);
                assert_eq!(body, "unknown question");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
