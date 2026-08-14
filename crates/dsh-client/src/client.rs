//! `HarnessClient` — the high-level SDK runtime client (the Rust twin of
//! `@deepseek-ai/dsh-sdk-client`'s `HarnessClient`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dsh_wire::jsonrpc::InboundRequest;
use dsh_wire::types::{
    method, ContentBlock, InitializeParams, InitializeResult, SessionEventNotification,
    SessionPromptParams, SessionStatusNotification, SubagentFinishedNotification,
    SubagentStartedNotification,
};
use dsh_wire::{Notification, Peer, WireError};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::error::ClientError;
use crate::launcher::RuntimeSpec;
use crate::process::{
    dispose_ladder, spawn_runtime, status_string, RuntimeProcess, SHUTDOWN_TIMEOUT,
};

/// Handshake options passed to [`HarnessClient::spawn`].
#[derive(Debug, Clone)]
pub struct InitOptions {
    /// Working directory recorded on every SDK-created session's header.
    pub cwd: String,
    /// Provider route every SDK-created agent runs on.
    pub provider: String,
    /// Model name every SDK-created agent runs on.
    pub model: String,
    /// Optional positive output-token cap.
    pub max_tokens: Option<u64>,
    /// Fixed session id instead of a minted one; used to resume a persisted
    /// session across runtime restarts (integration tests, session restore).
    pub session_id: Option<String>,
}

/// Typed events streamed from the runtime, in wire order.
#[derive(Debug, Clone)]
pub enum ClientEvent {
    SessionEvent(SessionEventNotification),
    SessionStatus(SessionStatusNotification),
    SubagentStarted(SubagentStartedNotification),
    SubagentFinished(SubagentFinishedNotification),
    /// A notification whose method this client does not know.
    Unknown {
        method: String,
        params: Option<Value>,
    },
    /// A known notification whose payload failed to parse.
    Protocol {
        method: String,
        error: String,
    },
}

impl ClientEvent {
    /// One-line summary for diagnostics and the M0 headless runner.
    pub fn summary(&self) -> String {
        match self {
            ClientEvent::SessionEvent(n) => {
                format!("session.event seq={} type={}", n.event.seq, n.event.kind)
            }
            ClientEvent::SessionStatus(n) => {
                format!("session.status {}={}", n.session_id, n.status)
            }
            ClientEvent::SubagentStarted(n) => format!(
                "subagent.started {} -> {}",
                n.parent_session_id, n.child_session_id
            ),
            ClientEvent::SubagentFinished(n) => {
                format!("subagent.finished {} {}", n.agent_id, n.status)
            }
            ClientEvent::Unknown { method, .. } => format!("unknown notification {method}"),
            ClientEvent::Protocol { method, error } => format!("malformed {method}: {error}"),
        }
    }
}

/// The default request timeout for handshake and prompt-enqueue calls.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(0);

fn mint_session_id() -> String {
    let n = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("tui-{ms}-{n}")
}

/// Drives one SDK runtime subprocess. Not `Clone`; one client owns one child.
pub struct HarnessClient {
    peer: Peer,
    events: mpsc::UnboundedReceiver<ClientEvent>,
    requests: mpsc::UnboundedReceiver<InboundRequest>,
    session_id: String,
    capabilities: Vec<String>,
    process: RuntimeProcess,
    closed: bool,
}

impl HarnessClient {
    /// Spawns the runtime, performs the `initialize` handshake (reaping and
    /// retrying once with a fresh subprocess on failure), and returns a
    /// ready client. `extra_env` is merged over the inherited environment —
    /// callers own credential policy (e.g. `DEEPSEEK_BASE_URL` + mock key for
    /// keyless tests).
    pub async fn spawn(
        spec: RuntimeSpec,
        extra_env: &[(String, String)],
        init: InitOptions,
    ) -> Result<HarnessClient, ClientError> {
        let mut last_err: Option<ClientError> = None;
        for attempt in 0..2 {
            match Self::handshake_once(&spec, extra_env, &init).await {
                Ok(client) => return Ok(client),
                Err(e) => {
                    tracing::warn!(attempt, error = %e, "handshake failed; retrying with fresh runtime");
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| ClientError::Handshake("no attempt made".into())))
    }

    async fn handshake_once(
        spec: &RuntimeSpec,
        extra_env: &[(String, String)],
        init: &InitOptions,
    ) -> Result<HarnessClient, ClientError> {
        let mut proc = spawn_runtime(spec, extra_env)?;
        let stdout = proc
            .child
            .stdout
            .take()
            .ok_or_else(|| ClientError::Launch("stdout pipe unavailable".into()))?;
        let stdin = proc
            .child
            .stdin
            .take()
            .ok_or_else(|| ClientError::Launch("stdin pipe unavailable".into()))?;
        let (peer, notif_rx, req_rx) = Peer::connect(stdout, stdin);

        let params = InitializeParams {
            cwd: init.cwd.clone(),
            provider: init.provider.clone(),
            model: init.model.clone(),
            max_tokens: init.max_tokens,
        };
        let result: Result<InitializeResult, WireError> = peer
            .request(method::INITIALIZE, Some(&params), REQUEST_TIMEOUT)
            .await;

        let result = match result {
            Ok(r) => r,
            Err(e) => {
                // The runtime may have crashed at boot; surface its exit.
                // `try_wait` alone can miss a just-exited child on Windows, so
                // give the exit status a short bounded wait before falling
                // back to a plain handshake error.
                let mut status = proc.child.try_wait().map_err(WireError::Io)?;
                if status.is_none() {
                    status = match tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        proc.child.wait(),
                    )
                    .await
                    {
                        Ok(Ok(s)) => Some(s),
                        _ => None,
                    };
                }
                let err = if let Some(status) = status {
                    let tail = proc.stderr_tail.lock().unwrap().clone();
                    ClientError::RuntimeExited {
                        status: status_string(&status),
                        stderr_tail: tail,
                    }
                } else {
                    ClientError::Handshake(e.to_string())
                };
                peer.close();
                dispose_ladder(&mut proc.child).await;
                return Err(err);
            }
        };

        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            pump_notifications(notif_rx, tx).await;
        });

        Ok(HarnessClient {
            peer,
            events: rx,
            requests: req_rx,
            session_id: init.session_id.clone().unwrap_or_else(mint_session_id),
            capabilities: result.capabilities,
            process: proc,
            closed: false,
        })
    }

    /// The client's own session id (unknown to the server; lazily created on
    /// first prompt).
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Extension capabilities advertised by the runtime (`initialize.capabilities`).
    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    /// Whether the runtime advertised a capability (M2/M3 extension gating).
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// Next typed client event, or `None` when the runtime stream ended.
    pub async fn next_event(&mut self) -> Option<ClientEvent> {
        if self.closed {
            return None;
        }
        self.events.recv().await
    }

    /// Next server-to-client request (M2 interaction responder surface).
    pub async fn next_request(&mut self) -> Option<InboundRequest> {
        if self.closed {
            return None;
        }
        self.requests.recv().await
    }

    /// Queues one text prompt on this client's session; returns the durable
    /// enqueue receipt (`messageId`). The receipt identifies inbox admission,
    /// not a turn outcome — observe `session.status` for idle.
    pub async fn prompt(&mut self, text: &str) -> Result<String, ClientError> {
        let params = SessionPromptParams {
            session_id: self.session_id.clone(),
            content_blocks: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        };
        let result: dsh_wire::types::SessionPromptResult =
            self.request(method::SESSION_PROMPT, Some(&params)).await?;
        Ok(result.message_id)
    }

    /// Cancels the in-flight turn on this client's session (M2 wire
    /// extension; unsupported on pre-extension runtimes).
    pub async fn cancel(&mut self) -> Result<(), ClientError> {
        if !self.has_capability("session.cancel") {
            return Err(ClientError::Unsupported(
                "session/cancel (M2 wire extension)",
            ));
        }
        let params = dsh_wire::types::SessionCancelParams {
            session_id: self.session_id.clone(),
        };
        self.request::<_, Value>(method::SESSION_CANCEL, Some(&params))
            .await?;
        Ok(())
    }

    /// Answers a pending interaction (M2 wire extension).
    pub async fn answer_interaction(
        &mut self,
        _interaction_id: &str,
        _answer: Value,
    ) -> Result<(), ClientError> {
        Err(ClientError::Unsupported(
            "interaction/answer (M2 wire extension)",
        ))
    }

    /// Protocol `shutdown`, then the dispose ladder. Idempotent; a closed
    /// client refuses reuse.
    pub async fn close(&mut self) -> Result<(), ClientError> {
        if self.closed {
            return Ok(());
        }
        let _ = tokio::time::timeout(
            SHUTDOWN_TIMEOUT,
            self.peer
                .request::<(), Value>(method::SHUTDOWN, None, SHUTDOWN_TIMEOUT),
        )
        .await;
        self.peer.close();
        dispose_ladder(&mut self.process.child).await;
        self.closed = true;
        Ok(())
    }

    /// Bounded stderr tail for diagnostics.
    pub fn stderr_tail(&self) -> String {
        self.process.stderr_tail.lock().unwrap().clone()
    }

    async fn request<P: serde::Serialize, R: serde::de::DeserializeOwned>(
        &mut self,
        method_name: &str,
        params: Option<&P>,
    ) -> Result<R, ClientError> {
        match self
            .peer
            .request(method_name, params, REQUEST_TIMEOUT)
            .await
        {
            Ok(r) => Ok(r),
            Err(e) => {
                if let Some(status) = self
                    .process
                    .child
                    .try_wait()
                    .map_err(|io| ClientError::Wire(WireError::Io(io)))?
                {
                    return Err(ClientError::RuntimeExited {
                        status: status_string(&status),
                        stderr_tail: self.stderr_tail(),
                    });
                }
                Err(ClientError::Wire(e))
            }
        }
    }
}

/// Parses raw notifications into typed client events until the stream ends.
async fn pump_notifications(
    mut notif_rx: mpsc::UnboundedReceiver<Notification>,
    tx: mpsc::UnboundedSender<ClientEvent>,
) {
    while let Some(n) = notif_rx.recv().await {
        let event = match n.method.as_str() {
            method::SESSION_EVENT => parse_notification(n, |p| {
                serde_json::from_value::<SessionEventNotification>(p).map(ClientEvent::SessionEvent)
            }),
            method::SESSION_STATUS => parse_notification(n, |p| {
                serde_json::from_value::<SessionStatusNotification>(p)
                    .map(ClientEvent::SessionStatus)
            }),
            method::SUBAGENT_STARTED => parse_notification(n, |p| {
                serde_json::from_value::<SubagentStartedNotification>(p)
                    .map(ClientEvent::SubagentStarted)
            }),
            method::SUBAGENT_FINISHED => parse_notification(n, |p| {
                serde_json::from_value::<SubagentFinishedNotification>(p)
                    .map(ClientEvent::SubagentFinished)
            }),
            other => ClientEvent::Unknown {
                method: other.to_string(),
                params: n.params,
            },
        };
        if tx.send(event).is_err() {
            break;
        }
    }
}

fn parse_notification<T>(
    n: Notification,
    parse: impl FnOnce(Value) -> Result<T, serde_json::Error>,
) -> ClientEvent
where
    T: Into<ClientEvent>,
{
    match n.params {
        Some(p) => match parse(p) {
            Ok(v) => v.into(),
            Err(e) => ClientEvent::Protocol {
                method: n.method,
                error: e.to_string(),
            },
        },
        None => ClientEvent::Protocol {
            method: n.method,
            error: "missing params".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn pump_delivers_typed_and_unknown_events() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (notif_tx, notif_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            pump_notifications(notif_rx, tx).await;
        });
        notif_tx
            .send(Notification {
                method: method::SESSION_EVENT.into(),
                params: Some(json!({"sessionId":"s","event":{"type":"turn/start","seq":0,"time":1,"data":{"turn":1}}})),
            })
            .unwrap();
        notif_tx
            .send(Notification {
                method: "future/method".into(),
                params: Some(json!({"x":1})),
            })
            .unwrap();
        notif_tx
            .send(Notification {
                method: method::SESSION_STATUS.into(),
                params: Some(json!({"sessionId":"s","status":"running"})),
            })
            .unwrap();
        notif_tx
            .send(Notification {
                method: method::SESSION_EVENT.into(),
                params: Some(json!({"broken": true})),
            })
            .unwrap();
        drop(notif_tx);

        let e1 = rx.recv().await.unwrap();
        assert!(matches!(e1, ClientEvent::SessionEvent(n) if n.event.kind == "turn/start"));
        let e2 = rx.recv().await.unwrap();
        assert!(matches!(e2, ClientEvent::Unknown { method, .. } if method == "future/method"));
        let e3 = rx.recv().await.unwrap();
        assert!(
            matches!(e3, ClientEvent::SessionStatus(n) if n.status == dsh_wire::SessionStatus::Running)
        );
        let e4 = rx.recv().await.unwrap();
        assert!(
            matches!(e4, ClientEvent::Protocol { method, .. } if method == method::SESSION_EVENT)
        );
        assert!(rx.recv().await.is_none());
    }

    #[test]
    fn minted_session_ids_are_unique() {
        let a = mint_session_id();
        let b = mint_session_id();
        assert_ne!(a, b);
    }

    #[test]
    fn summary_lines_are_single_line() {
        let ev = ClientEvent::SessionEvent(SessionEventNotification {
            session_id: "s".into(),
            event: dsh_wire::SessionEvent {
                kind: "turn/start".into(),
                seq: 0,
                time: 1,
                data: json!({}),
                surface_op: None,
                source_event_seqs: None,
                ignorable: None,
            },
        });
        assert!(!ev.summary().contains('\n'));
    }
}
