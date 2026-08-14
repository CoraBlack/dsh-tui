//! SessionStore — routes the typed client event stream to per-session fold
//! states, preserving insertion order for the session list view.

use std::collections::HashMap;

use dsh_wire::types::SessionStatus;

use crate::client::ClientEvent;
use crate::session::SessionState;

/// All fold states the client knows, keyed by session id.
///
/// A session is created lazily on first mention (a `session.event` or
/// `session.status` for an unknown id) and never removed — session deletion
/// is out of v1 scope (harness persistence is append-only).
#[derive(Debug, Default)]
pub struct SessionStore {
    sessions: HashMap<String, SessionState>,
    /// Session ids in first-seen order (the session list view order).
    order: Vec<String>,
    /// Subagent runs keyed by their parent session, in start order.
    children: HashMap<String, Vec<SubagentRun>>,
}

/// One in-process subagent run of a parent session: the delegating parent
/// and the child session id with its latest known status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRun {
    pub child_session_id: String,
    /// `running` until the finished notification, then its mapped status.
    pub status: String,
}

impl SessionStore {
    pub fn new() -> Self {
        SessionStore::default()
    }

    /// Number of known sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Session ids in first-seen order.
    pub fn ids(&self) -> &[String] {
        &self.order
    }

    /// Iterates sessions in first-seen order.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionState> {
        self.order.iter().filter_map(|id| self.sessions.get(id))
    }

    /// Borrows one session's fold state.
    pub fn get(&self, session_id: &str) -> Option<&SessionState> {
        self.sessions.get(session_id)
    }

    /// Mutably borrows one session's fold state.
    pub fn get_mut(&mut self, session_id: &str) -> Option<&mut SessionState> {
        self.sessions.get_mut(session_id)
    }

    /// Returns the fold state for `session_id`, creating it on first mention.
    pub fn ensure(&mut self, session_id: &str) -> &mut SessionState {
        if !self.sessions.contains_key(session_id) {
            self.order.push(session_id.to_string());
            self.sessions.insert(
                session_id.to_string(),
                SessionState::new(session_id.to_string()),
            );
        }
        self.sessions
            .get_mut(session_id)
            .expect("session just ensured")
    }

    /// Applies one typed client event: session events fold into the owning
    /// session, status notifications update its lifecycle state, subagent
    /// notifications materialize both sessions and track the child run.
    pub fn apply(&mut self, event: &ClientEvent) {
        match event {
            ClientEvent::SessionEvent(n) => self.ensure(&n.session_id).apply(&n.event),
            ClientEvent::SessionStatus(n) => {
                self.ensure(&n.session_id).status = n.status;
            }
            ClientEvent::SubagentStarted(n) => {
                self.ensure(&n.parent_session_id);
                self.ensure(&n.child_session_id);
                let children = self
                    .children
                    .entry(n.parent_session_id.clone())
                    .or_default();
                if !children
                    .iter()
                    .any(|run| run.child_session_id == n.child_session_id)
                {
                    children.push(SubagentRun {
                        child_session_id: n.child_session_id.clone(),
                        status: "running".into(),
                    });
                }
            }
            ClientEvent::SubagentFinished(n) => {
                self.ensure(&n.parent_session_id);
                self.ensure(&n.child_session_id);
                if let Some(children) = self.children.get_mut(&n.parent_session_id) {
                    if let Some(run) = children
                        .iter_mut()
                        .find(|run| run.child_session_id == n.child_session_id)
                    {
                        run.status = n.status.clone();
                    }
                }
            }
            ClientEvent::Unknown { .. } | ClientEvent::Protocol { .. } => {}
        }
    }

    /// The parent session's subagent runs, in start order.
    pub fn children_of(&self, parent_session_id: &str) -> &[SubagentRun] {
        self.children
            .get(parent_session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The current status of one session, defaulting to idle for unknown ids.
    pub fn status_of(&self, session_id: &str) -> SessionStatus {
        self.sessions
            .get(session_id)
            .map(|s| s.status)
            .unwrap_or(SessionStatus::Idle)
    }

    /// Restores a persisted session from its fetched raw event log: folds
    /// every event into a fresh state and registers the session. The status
    /// stays idle (no live runtime); subsequent live events fold on top.
    pub fn restore(&mut self, session_id: &str, events: &[dsh_wire::types::SessionEvent]) {
        let state = self.ensure(session_id);
        for event in events {
            state.apply(event);
        }
        state.status = SessionStatus::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_wire::types::{SessionEventNotification, SessionStatusNotification};
    use serde_json::json;

    fn event_notification(session_id: &str, kind: &str, seq: u64) -> ClientEvent {
        let data = match kind {
            "todo/write" => json!({"todos": []}),
            "turn/end" => json!({"turn": 1, "reason": "success"}),
            _ => json!({"turn": 1}),
        };
        ClientEvent::SessionEvent(SessionEventNotification {
            session_id: session_id.into(),
            event: serde_json::from_value(json!({
                "type": kind, "seq": seq, "time": seq, "data": data
            }))
            .unwrap(),
        })
    }

    fn status_notification(session_id: &str, status: SessionStatus) -> ClientEvent {
        ClientEvent::SessionStatus(SessionStatusNotification {
            session_id: session_id.into(),
            status,
        })
    }

    #[test]
    fn routes_events_to_their_sessions() {
        let mut store = SessionStore::new();
        store.apply(&event_notification("s1", "turn/start", 0));
        store.apply(&event_notification("s2", "turn/start", 0));
        store.apply(&event_notification("s1", "turn/end", 1));
        assert_eq!(store.len(), 2);
        assert_eq!(store.ids(), &["s1".to_string(), "s2".to_string()]);
        assert_eq!(
            store.get("s1").unwrap().last_turn_end_reason.as_deref(),
            Some("success")
        );
        assert!(store.get("s2").unwrap().last_turn_end_reason.is_none());
    }

    #[test]
    fn status_notifications_update_lifecycle() {
        let mut store = SessionStore::new();
        store.apply(&status_notification("s1", SessionStatus::Running));
        assert_eq!(store.status_of("s1"), SessionStatus::Running);
        store.apply(&status_notification("s1", SessionStatus::Idle));
        assert_eq!(store.status_of("s1"), SessionStatus::Idle);
        // Unknown sessions default to idle.
        assert_eq!(store.status_of("ghost"), SessionStatus::Idle);
    }

    #[test]
    fn ensure_is_idempotent_and_preserves_order() {
        let mut store = SessionStore::new();
        store.ensure("a");
        store.ensure("b");
        store.ensure("a");
        assert_eq!(store.ids(), &["a".to_string(), "b".to_string()]);
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn subagent_notifications_materialize_both_sessions() {
        let mut store = SessionStore::new();
        store.apply(&ClientEvent::SubagentStarted(
            dsh_wire::types::SubagentStartedNotification {
                parent_session_id: "parent".into(),
                child_session_id: "child".into(),
            },
        ));
        assert_eq!(store.len(), 2);
        assert!(store.get("parent").is_some());
        assert!(store.get("child").is_some());
    }

    #[test]
    fn subagent_runs_track_status_on_the_parent() {
        let mut store = SessionStore::new();
        store.apply(&ClientEvent::SubagentStarted(
            dsh_wire::types::SubagentStartedNotification {
                parent_session_id: "parent".into(),
                child_session_id: "child".into(),
            },
        ));
        assert_eq!(store.children_of("parent").len(), 1);
        assert_eq!(store.children_of("parent")[0].child_session_id, "child");
        assert_eq!(store.children_of("parent")[0].status, "running");

        store.apply(&ClientEvent::SubagentFinished(
            dsh_wire::types::SubagentFinishedNotification {
                provider: "spawn".into(),
                agent_id: "child".into(),
                parent_session_id: "parent".into(),
                child_session_id: "child".into(),
                status: "ok".into(),
                stop_reason: "completed".into(),
                last_assistant_message: None,
            },
        ));
        assert_eq!(store.children_of("parent")[0].status, "ok");
        assert!(store.children_of("ghost").is_empty());
    }

    #[test]
    fn unknown_and_protocol_events_are_ignored() {
        let mut store = SessionStore::new();
        store.apply(&ClientEvent::Unknown {
            method: "future/method".into(),
            params: None,
        });
        store.apply(&ClientEvent::Protocol {
            method: "session.event".into(),
            error: "boom".into(),
        });
        assert!(store.is_empty());
    }

    #[test]
    fn restore_folds_a_fetched_log_and_keeps_it_idle() {
        let mut store = SessionStore::new();
        let events = [
            serde_json::from_value(json!({
                "type": "user/message", "seq": 0, "time": 1,
                "data": {"id": "u1", "role": "user",
                    "content": [{"type": "text", "text": "hello"}],
                    "source": {"kind": "user"}}
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "type": "turn/end", "seq": 1, "time": 2,
                "data": {"turn": 1, "reason": {"kind": "completed"}}
            }))
            .unwrap(),
        ];
        store.restore("old", &events);
        let state = store.get("old").expect("restored session");
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].text, "hello");
        assert_eq!(state.last_turn_end_reason.as_deref(), Some("completed"));
        assert_eq!(state.status, SessionStatus::Idle);
    }
}
