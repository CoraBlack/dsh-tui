//! Session fold — a pure function of the durable event stream that produces
//! the renderable conversation state.
//!
//! Rules (mirroring the harness session-log semantics):
//! - Only durable facts (`session.event`) are consumed; nothing model-visible
//!   is invented here. What the UI draws can be reconstructed from the log.
//! - `assistant/chunk` events accumulate into a live preview; the committed
//!   `assistant/message` event is the durable commit point and replaces it.
//! - An unrecognized event kind without `ignorable: true` refuses
//!   reconstruction (`reconstruction_ok() == false`); an unrecognized
//!   `ignorable` event is skipped.
//! - Malformed payloads on a KNOWN kind never panic: the first one is
//!   recorded as `protocol_error` and the event is skipped.

use std::collections::{HashMap, VecDeque};

use dsh_wire::types::{
    ApprovalAskedEventData, ApprovalDecidedEventData, AssistantChunkEventData,
    AssistantMessageEventData, ContentBlock, InboxSplicedEventData, MessageLite, SessionEvent,
    SessionStatus, SessionTitleEventData, StepEventData, StreamChunk, ToolCallEventData,
    ToolResultEventData, TuiApprovalRequestEventData, TuiBridgeReadyEventData, TurnEndEventData,
    TurnStartEventData, UserMessageEventData,
};

/// Bounded raw-event window kept for replay and debugging.
pub const EVENT_WINDOW_MAX: usize = 10_000;

/// One approval request awaiting a human decision, as streamed by the
/// wrapper `tui-bridge` plugin.
#[derive(Debug, Clone)]
pub struct TuiApprovalRequestView {
    pub interaction_id: String,
    /// The bridge's loopback answer port.
    pub port: u16,
    pub tool_name: String,
    pub call_id: Option<String>,
    pub reason: Option<String>,
}

/// One committed message on the model-visible surface, as rendered.
#[derive(Debug, Clone)]
pub struct MessageView {
    /// Stable message id from the wire.
    pub id: String,
    /// `user` | `assistant` | `tool`.
    pub role: String,
    /// Concatenated `text` blocks.
    pub text: String,
    /// Concatenated `reasoning` blocks.
    pub reasoning: String,
    /// Raw blocks (tool calls, images, …) for rich rendering.
    pub blocks: Vec<ContentBlock>,
    /// Seq of the event that committed this message.
    pub seq: u64,
}

/// One tool invocation paired with its result.
#[derive(Debug, Clone)]
pub struct ToolCallView {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    pub turn: u64,
    pub step: u64,
    /// Attached when the matching `tool/result` arrives.
    pub result_text: Option<String>,
    /// Internal failure identity, when the tool reported one.
    pub result_error: Option<(String, String)>,
}

/// Live streaming preview accumulated from `assistant/chunk` events.
#[derive(Debug, Clone, Default)]
pub struct StreamingState {
    pub turn: u64,
    pub step: u64,
    pub text: String,
    pub reasoning: String,
    /// In-flight tool calls keyed by call id (delta accumulation).
    pub tool_calls: HashMap<String, ToolCallView>,
}

impl StreamingState {
    /// Applies one chunk to the preview; unknown chunk kinds are ignored.
    fn apply_chunk(&mut self, chunk: &StreamChunk) {
        match chunk {
            StreamChunk::TextDelta { text, .. } => self.text.push_str(text),
            StreamChunk::ReasoningDelta { text, .. } => self.reasoning.push_str(text),
            StreamChunk::ToolCallDelta {
                id,
                name,
                arguments_delta,
                ..
            } => {
                let entry = self
                    .tool_calls
                    .entry(id.clone())
                    .or_insert_with(|| ToolCallView {
                        call_id: id.clone(),
                        name: name.clone().unwrap_or_else(|| "tool".to_string()),
                        arguments: String::new(),
                        turn: self.turn,
                        step: self.step,
                        result_text: None,
                        result_error: None,
                    });
                if let Some(name) = name {
                    entry.name = name.clone();
                }
                entry.arguments.push_str(arguments_delta);
            }
            _ => {}
        }
    }
}

/// The renderable state of one session, folded from its event stream.
#[derive(Debug, Clone)]
pub struct SessionState {
    pub session_id: String,
    /// Committed messages in surface order.
    pub messages: Vec<MessageView>,
    /// Tool calls by call id, including streaming ones.
    pub tool_calls: HashMap<String, ToolCallView>,
    /// Live preview from `assistant/chunk`; cleared by the commit point.
    pub streaming: Option<StreamingState>,
    /// Whole-agent lifecycle state (from `session.status` notifications).
    pub status: SessionStatus,
    /// Current turn and step counters, when inside one.
    pub turn: Option<u64>,
    pub step: Option<u64>,
    /// Terminal reason of the last `turn/end`.
    pub last_turn_end_reason: Option<String>,
    /// Effective approval policy, when an `approval/policy` event was seen.
    pub approval_policy: Option<String>,
    /// Latest `todo/write` payload (raw).
    pub todos: Option<serde_json::Value>,
    /// Latest `request/header` payload (raw).
    pub last_request_header: Option<serde_json::Value>,
    /// Latest `session/title` (declaration-merged by `dsh-session-title`).
    pub session_title: Option<String>,
    /// Approval requests streamed by the wrapper `tui-bridge` plugin, keyed
    /// by interaction id, awaiting a human answer.
    pub pending_approvals: HashMap<String, TuiApprovalRequestView>,
    /// Interaction ids in arrival order (HashMap values have no stable order).
    pending_approval_order: Vec<String>,
    /// Decided approval outcomes by request id (log-only audit echo).
    pub approval_decisions: HashMap<String, String>,
    /// The bridge's loopback port, from the latest `tui/bridge-ready`
    /// broadcast or `tui/approval-request` event (both carry it).
    pub bridge_port: Option<u16>,
    /// First malformed known-event payload, if any.
    pub protocol_error: Option<String>,
    /// Bounded raw-event window, oldest first.
    pub event_window: VecDeque<SessionEvent>,
    /// An unrecognized required event was seen — the log cannot be safely
    /// reconstructed (`reconstruction_ok()` is false).
    saw_unknown_required: bool,
}

impl SessionState {
    pub fn new(session_id: String) -> Self {
        SessionState {
            session_id,
            messages: Vec::new(),
            tool_calls: HashMap::new(),
            streaming: None,
            status: SessionStatus::Idle,
            turn: None,
            step: None,
            last_turn_end_reason: None,
            approval_policy: None,
            todos: None,
            last_request_header: None,
            session_title: None,
            pending_approvals: HashMap::new(),
            pending_approval_order: Vec::new(),
            approval_decisions: HashMap::new(),
            bridge_port: None,
            protocol_error: None,
            event_window: VecDeque::new(),
            saw_unknown_required: false,
        }
    }

    /// Whether the folded log is complete: false when an unrecognized
    /// required event was encountered.
    pub fn reconstruction_ok(&self) -> bool {
        !self.saw_unknown_required
    }

    /// Folds one durable event into the state. Total: never panics.
    pub fn apply(&mut self, event: &SessionEvent) {
        self.retain_window(event);
        match event.kind.as_str() {
            "turn/start" => self.apply_turn_start(event),
            "turn/end" => self.apply_turn_end(event),
            "step/start" | "step/end" => self.apply_step(event),
            "user/message" => self.apply_user_message(event),
            "assistant/chunk" => self.apply_chunk(event),
            "assistant/message" => self.apply_assistant_message(event),
            "tool/call" => self.apply_tool_call(event),
            "tool/result" => self.apply_tool_result(event),
            "todo/write" => self.apply_todo(event),
            "request/header" => self.apply_request_header(event),
            "request/context" => { /* log-only route metadata; not rendered */ }
            "approval/policy" => self.apply_approval_policy(event),
            "approval/asked" => self.apply_approval_asked(event),
            "approval/decided" => self.apply_approval_decided(event),
            "agent/inbox/spliced" => self.apply_inbox_spliced(event),
            "session/title" => self.apply_session_title(event),
            "tui/approval-request" => self.apply_tui_approval_request(event),
            "tui/bridge-ready" => self.apply_tui_bridge_ready(event),
            other => self.apply_unknown(event, other),
        }
    }

    fn retain_window(&mut self, event: &SessionEvent) {
        self.event_window.push_back(event.clone());
        while self.event_window.len() > EVENT_WINDOW_MAX {
            self.event_window.pop_front();
        }
    }

    fn apply_turn_start(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<TurnStartEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        self.turn = Some(data.turn);
        self.step = None;
    }

    fn apply_turn_end(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<TurnEndEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        self.last_turn_end_reason = Some(data.reason_label());
        self.turn = None;
        self.step = None;
        self.streaming = None;
    }

    fn apply_step(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<StepEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        self.turn = Some(data.turn);
        self.step = Some(data.step);
    }

    fn apply_user_message(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<UserMessageEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        let view = message_view(event.seq, &data);
        self.messages.push(view);
    }

    /// `assistant/chunk` is a live preview: an unparseable chunk is skipped
    /// (debug-logged), never a `protocol_error` — the committed
    /// `assistant/message` is the durable commit point and supersedes the
    /// preview, so a dropped chunk cannot corrupt reconstruction.
    fn apply_chunk(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<AssistantChunkEventData>(event.data.clone()) else {
            tracing::debug!(seq = event.seq, "unparseable assistant/chunk skipped");
            return;
        };
        let stream = self.streaming.get_or_insert_with(|| StreamingState {
            turn: data.turn,
            step: data.step,
            ..StreamingState::default()
        });
        stream.apply_chunk(&data.chunk);
    }

    fn apply_assistant_message(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<AssistantMessageEventData>(event.data.clone())
        else {
            self.record_protocol_error(event);
            return;
        };
        let view = message_view(event.seq, &data.message);
        self.messages.push(view);
        // The committed message is the durable commit point; the live preview
        // of the same step is superseded.
        self.streaming = None;
    }

    fn apply_tool_call(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<ToolCallEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        self.tool_calls.insert(
            data.call_id.clone(),
            ToolCallView {
                call_id: data.call_id,
                name: data.name,
                arguments: data.arguments,
                turn: data.turn,
                step: data.step,
                result_text: None,
                result_error: None,
            },
        );
    }

    fn apply_tool_result(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<ToolResultEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        let result_text = data.message.text();
        let error = data.error.map(|e| (e.name, e.code));
        if let Some(call) = self.tool_calls.get_mut(&data.message.id) {
            call.result_text = Some(result_text);
            call.result_error = error;
        }
    }

    fn apply_todo(&mut self, event: &SessionEvent) {
        self.todos = Some(event.data.clone());
    }

    fn apply_request_header(&mut self, event: &SessionEvent) {
        self.last_request_header = Some(event.data.clone());
    }

    fn apply_approval_policy(&mut self, event: &SessionEvent) {
        // The merged `approval/policy` payload is either the policy string
        // itself or an object carrying it under `policy`; parse tolerantly.
        let policy = event.data.as_str().map(str::to_string).or_else(|| {
            event
                .data
                .get("policy")
                .and_then(|p| p.as_str())
                .map(str::to_string)
        });
        if let Some(policy) = policy {
            self.approval_policy = Some(policy);
        } else {
            self.record_protocol_error(event);
        }
    }

    /// `agent/inbox/spliced` is part of the known vocabulary (declaration-
    /// merged by `dsh-agent`); the fold validates the payload and keeps the
    /// log reconstructable but does not render pending-message bookkeeping.
    fn apply_inbox_spliced(&mut self, event: &SessionEvent) {
        let Ok(_data) = serde_json::from_value::<InboxSplicedEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
    }

    /// `approval/asked` is log-only audit; known vocabulary, not rendered.
    fn apply_approval_asked(&mut self, event: &SessionEvent) {
        let Ok(_data) = serde_json::from_value::<ApprovalAskedEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
    }

    /// `approval/decided` echoes the outcome by request id (audit).
    fn apply_approval_decided(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<ApprovalDecidedEventData>(event.data.clone())
        else {
            self.record_protocol_error(event);
            return;
        };
        self.approval_decisions.insert(data.id, data.outcome);
    }

    /// `session/title` records the latest-wins title (used by the session
    /// list in M3).
    fn apply_session_title(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<SessionTitleEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        self.session_title = Some(data.title);
    }

    /// `tui/approval-request` (wrapper `tui-bridge`) registers a pending
    /// approval awaiting the human; the UI answers over the bridge's port.
    fn apply_tui_approval_request(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<TuiApprovalRequestEventData>(event.data.clone())
        else {
            self.record_protocol_error(event);
            return;
        };
        self.bridge_port = Some(data.port);
        if !self.pending_approvals.contains_key(&data.interaction_id) {
            self.pending_approval_order
                .push(data.interaction_id.clone());
        }
        self.pending_approvals.insert(
            data.interaction_id.clone(),
            TuiApprovalRequestView {
                interaction_id: data.interaction_id,
                port: data.port,
                tool_name: data.tool_name,
                call_id: data.call_id,
                reason: data.reason,
            },
        );
    }

    /// `tui/bridge-ready` (wrapper `tui-bridge`) broadcasts the bridge's
    /// loopback port once per created session, so cancel/answer calls can
    /// reach it before any approval request exists.
    fn apply_tui_bridge_ready(&mut self, event: &SessionEvent) {
        let Ok(data) = serde_json::from_value::<TuiBridgeReadyEventData>(event.data.clone()) else {
            self.record_protocol_error(event);
            return;
        };
        self.bridge_port = Some(data.port);
    }

    /// Pending approvals in arrival order.
    pub fn approvals_in_order(&self) -> Vec<TuiApprovalRequestView> {
        self.pending_approval_order
            .iter()
            .filter_map(|id| self.pending_approvals.get(id).cloned())
            .collect()
    }

    /// Removes and returns one pending approval by interaction id.
    pub fn take_approval(&mut self, interaction_id: &str) -> Option<TuiApprovalRequestView> {
        self.pending_approval_order
            .retain(|id| id != interaction_id);
        self.pending_approvals.remove(interaction_id)
    }

    fn apply_unknown(&mut self, event: &SessionEvent, kind: &str) {
        if event.ignorable == Some(true) {
            // Purely informational; skipping cannot affect reconstruction.
            return;
        }
        self.saw_unknown_required = true;
        tracing::warn!(kind, seq = event.seq, "unrecognized required session event");
    }

    fn record_protocol_error(&mut self, event: &SessionEvent) {
        if self.protocol_error.is_none() {
            let data: String = serde_json::to_string(&event.data).unwrap_or_default();
            let preview: String = data.chars().take(200).collect();
            self.protocol_error = Some(format!(
                "malformed {} event at seq {}: {preview}",
                event.kind, event.seq
            ));
        }
    }
}

/// Builds the renderable view of one committed message.
fn message_view(seq: u64, message: &MessageLite) -> MessageView {
    let mut reasoning = String::new();
    for block in &message.content {
        if let ContentBlock::Reasoning { text: r } = block {
            reasoning.push_str(r);
        }
    }
    MessageView {
        id: message.id.clone(),
        role: message.role.clone(),
        // Visible text includes nested tool-result content (MessageLite::text).
        text: message.text(),
        reasoning,
        blocks: message.content.clone(),
        seq,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(kind: &str, seq: u64, data: serde_json::Value) -> SessionEvent {
        serde_json::from_value(json!({
            "type": kind, "seq": seq, "time": seq, "data": data
        }))
        .unwrap()
    }

    fn turn_start(seq: u64) -> SessionEvent {
        event("turn/start", seq, json!({"turn": 1}))
    }

    fn user_message(seq: u64, id: &str, text: &str) -> SessionEvent {
        event(
            "user/message",
            seq,
            json!({
                "id": id, "role": "user",
                "content": [{"type": "text", "text": text}],
                "source": {"kind": "user"}
            }),
        )
    }

    fn text_delta(seq: u64, text: &str) -> SessionEvent {
        event(
            "assistant/chunk",
            seq,
            json!({"turn": 1, "step": 1, "chunk": {"type": "text-delta", "index": 0, "text": text}}),
        )
    }

    fn reasoning_delta(seq: u64, text: &str) -> SessionEvent {
        event(
            "assistant/chunk",
            seq,
            json!({"turn": 1, "step": 1, "chunk": {"type": "reasoning-delta", "index": 0, "text": text}}),
        )
    }

    fn assistant_message(seq: u64, id: &str, text: &str, reasoning: &str) -> SessionEvent {
        let mut content = Vec::new();
        if !reasoning.is_empty() {
            content.push(json!({"type": "reasoning", "text": reasoning}));
        }
        content.push(json!({"type": "text", "text": text}));
        event(
            "assistant/message",
            seq,
            json!({"turn": 1, "step": 1, "message": {
                "id": id, "role": "assistant",
                "content": content,
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        )
    }

    fn turn_end(seq: u64, reason: &str) -> SessionEvent {
        event("turn/end", seq, json!({"turn": 1, "reason": reason}))
    }

    fn full_turn() -> Vec<SessionEvent> {
        vec![
            turn_start(0),
            user_message(1, "u1", "ping"),
            text_delta(2, "hel"),
            text_delta(3, "lo"),
            reasoning_delta(4, "thinking…"),
            assistant_message(5, "a1", "hello", "thinking…"),
            turn_end(6, "success"),
        ]
    }

    #[test]
    fn folds_a_complete_turn() {
        let mut state = SessionState::new("s1".into());
        for e in full_turn() {
            state.apply(&e);
        }
        assert!(state.reconstruction_ok());
        assert_eq!(state.messages.len(), 2);
        assert_eq!(state.messages[0].role, "user");
        assert_eq!(state.messages[0].text, "ping");
        assert_eq!(state.messages[1].role, "assistant");
        assert_eq!(state.messages[1].text, "hello");
        assert_eq!(state.messages[1].reasoning, "thinking…");
        assert_eq!(state.last_turn_end_reason.as_deref(), Some("success"));
        assert_eq!(state.turn, None);
        assert!(state.streaming.is_none());
    }

    #[test]
    fn object_turn_end_reason_yields_kind_label() {
        // The real wire carries `{"reason": {"kind": "completed"}}`.
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "turn/end",
            0,
            json!({"turn": 1, "reason": {"kind": "completed"}}),
        ));
        assert_eq!(state.last_turn_end_reason.as_deref(), Some("completed"));
        assert!(state.protocol_error.is_none());
    }

    #[test]
    fn unparseable_chunk_is_skipped_not_malformed() {
        // A preview chunk with an unknown shape must not flag the log.
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "assistant/chunk",
            0,
            json!({"turn": 1, "step": 1, "chunk": {"type": "future-chunk", "x": 1}}),
        ));
        assert!(state.protocol_error.is_none());
        assert!(state.streaming.is_none());
    }

    #[test]
    fn chunks_accumulate_into_live_preview_and_commit_supersedes() {
        let mut state = SessionState::new("s1".into());
        state.apply(&turn_start(0));
        state.apply(&text_delta(1, "hel"));
        state.apply(&reasoning_delta(2, "think"));
        let stream = state.streaming.as_ref().expect("streaming preview");
        assert_eq!(stream.text, "hel");
        assert_eq!(stream.reasoning, "think");
        state.apply(&assistant_message(3, "a1", "hello", "think"));
        assert!(state.streaming.is_none(), "commit point clears the preview");
        assert_eq!(state.messages.last().unwrap().text, "hello");
    }

    #[test]
    fn tool_call_and_result_are_correlated() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "tool/call",
            0,
            json!({"turn": 1, "step": 1, "callId": "c1", "name": "bash", "arguments": "{\"cmd\":\"ls\"}"}),
        ));
        state.apply(&event(
            "tool/result",
            1,
            json!({"turn": 1, "step": 1, "message": {
                "id": "c1", "role": "user",
                "content": [{"type": "tool-result", "toolCallId": "c1", "content": [{"type": "text", "text": "src"}], "isError": false}],
                "source": {"kind": "tool", "callId": "c1"}
            }, "error": {"name": "E", "code": "X"}}),
        ));
        let call = state.tool_calls.get("c1").expect("tool call recorded");
        assert_eq!(call.name, "bash");
        assert_eq!(call.result_text.as_deref(), Some("src"));
        assert_eq!(call.result_error, Some(("E".to_string(), "X".to_string())));
    }

    #[test]
    fn unknown_ignorable_event_is_skipped() {
        let mut state = SessionState::new("s1".into());
        let mut unknown = event("future/event", 0, json!({"x": 1}));
        unknown.ignorable = Some(true);
        state.apply(&unknown);
        assert!(state.reconstruction_ok());
        assert!(state.protocol_error.is_none());
    }

    #[test]
    fn unknown_required_event_refuses_reconstruction() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event("future/required", 0, json!({"x": 1})));
        assert!(!state.reconstruction_ok());
    }

    #[test]
    fn malformed_known_event_records_protocol_error() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event("assistant/message", 0, json!({"nope": true})));
        assert!(state.protocol_error.is_some());
        assert!(state.messages.is_empty());
    }

    #[test]
    fn approval_policy_event_is_recorded() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event("approval/policy", 0, json!({"policy": "ask"})));
        assert_eq!(state.approval_policy.as_deref(), Some("ask"));
    }

    #[test]
    fn tui_approval_request_is_known_vocabulary_and_recorded() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "tui/approval-request",
            0,
            json!({
                "interactionId": "tui-abc",
                "port": 49152,
                "sessionId": "s1",
                "toolName": "bash",
                "callId": "call_1",
                "reason": "escalate sandbox"
            }),
        ));
        assert!(
            state.reconstruction_ok(),
            "bridge event must be known vocabulary"
        );
        assert!(state.protocol_error.is_none());
        let pending = state
            .pending_approvals
            .get("tui-abc")
            .expect("pending approval recorded");
        assert_eq!(pending.port, 49152);
        assert_eq!(pending.tool_name, "bash");
        assert_eq!(pending.call_id.as_deref(), Some("call_1"));
        assert_eq!(pending.reason.as_deref(), Some("escalate sandbox"));
        // A second request for the same interaction replaces the first.
        state.apply(&event(
            "tui/approval-request",
            1,
            json!({
                "interactionId": "tui-abc",
                "port": 49153,
                "sessionId": "s1",
                "toolName": "fs",
                "callId": null,
                "reason": null
            }),
        ));
        assert_eq!(state.pending_approvals.len(), 1);
        assert_eq!(state.pending_approvals["tui-abc"].tool_name, "fs");
    }

    #[test]
    fn approval_audit_events_are_known_vocabulary() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "approval/asked",
            0,
            json!({"id": "a1", "toolName": "bash", "callId": "c1", "reason": "escalate"}),
        ));
        state.apply(&event(
            "approval/decided",
            1,
            json!({"id": "a1", "outcome": "allowed-once"}),
        ));
        assert!(state.reconstruction_ok());
        assert!(state.protocol_error.is_none());
        assert_eq!(
            state.approval_decisions.get("a1").map(String::as_str),
            Some("allowed-once")
        );
    }

    #[test]
    fn bridge_ready_broadcasts_the_port_and_stays_known_vocabulary() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "tui/bridge-ready",
            0,
            json!({"port": 49152, "sessionId": "s1"}),
        ));
        assert!(state.reconstruction_ok());
        assert!(state.protocol_error.is_none());
        assert_eq!(state.bridge_port, Some(49152));
    }

    #[test]
    fn approval_event_records_the_bridge_port() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "tui/approval-request",
            0,
            json!({
                "interactionId": "tui-abc",
                "port": 49153,
                "sessionId": "s1",
                "toolName": "fs",
                "callId": null,
                "reason": null
            }),
        ));
        assert_eq!(state.bridge_port, Some(49153));
    }

    #[test]
    fn malformed_bridge_ready_records_protocol_error() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event("tui/bridge-ready", 0, json!({"port": "nope"})));
        assert!(state.protocol_error.is_some());
        assert_eq!(state.bridge_port, None);
    }

    #[test]
    fn event_window_is_bounded() {
        let mut state = SessionState::new("s1".into());
        for i in 0..(EVENT_WINDOW_MAX as u64 + 50) {
            state.apply(&event("todo/write", i, json!({"todos": []})));
        }
        assert_eq!(state.event_window.len(), EVENT_WINDOW_MAX);
        assert_eq!(state.event_window.front().unwrap().seq, 50);
        assert_eq!(
            state.event_window.back().unwrap().seq,
            EVENT_WINDOW_MAX as u64 + 49
        );
    }

    #[test]
    fn plugin_merged_events_are_known_vocabulary() {
        let mut state = SessionState::new("s1".into());
        state.apply(&event(
            "agent/inbox/spliced",
            0,
            json!({"target": "next-turn", "start": 0, "removedCount": 0, "inserted": []}),
        ));
        state.apply(&event(
            "session/title",
            1,
            json!({"title": "ping", "messageSeqs": [2], "source": "fallback"}),
        ));
        assert!(
            state.reconstruction_ok(),
            "merged events must not refuse reconstruction"
        );
        assert!(state.protocol_error.is_none());
        assert_eq!(state.session_title.as_deref(), Some("ping"));
    }

    #[test]
    fn full_real_vocabulary_folds_cleanly() {
        // The exact event sequence a real one-prompt turn produces (collected
        // from a live run against the scripted mock): nothing may be flagged
        // unknown-required or malformed.
        let mut state = SessionState::new("s1".into());
        let sequence = [
            ("turn/start", json!({"turn": 1})),
            (
                "agent/inbox/spliced",
                json!({"target": "next-turn", "start": 0, "removedCount": 0, "inserted": []}),
            ),
            (
                "user/message",
                json!({
                    "id": "u1", "role": "user",
                    "content": [{"type": "text", "text": "ping"}],
                    "source": {"kind": "user"}
                }),
            ),
            ("step/start", json!({"turn": 1, "step": 1})),
            ("request/header", json!({"header": {}, "reason": "turn"})),
            ("request/context", json!({"route": "deepseek-official"})),
            (
                "assistant/chunk",
                json!({"turn": 1, "step": 1, "chunk": {"type": "text-delta", "index": 0, "text": "hel"}}),
            ),
            (
                "assistant/message",
                json!({"turn": 1, "step": 1, "message": {
                    "id": "a1", "role": "assistant",
                    "content": [{"type": "text", "text": "hello"}],
                    "source": {"kind": "model", "provider": "p", "model": "m"}
                }}),
            ),
            ("step/end", json!({"turn": 1, "step": 1})),
            ("turn/end", json!({"turn": 1, "reason": "success"})),
            (
                "session/title",
                json!({"title": "ping", "messageSeqs": [2], "source": "fallback"}),
            ),
        ];
        for (seq, (kind, data)) in sequence.into_iter().enumerate() {
            state.apply(&event(kind, seq as u64, data));
        }
        assert!(
            state.reconstruction_ok(),
            "full vocabulary must reconstruct"
        );
        assert!(
            state.protocol_error.is_none(),
            "no payload may be malformed"
        );
        assert_eq!(state.messages.len(), 2);
        assert_eq!(state.messages[0].role, "user");
        assert_eq!(state.messages[0].text, "ping");
        assert_eq!(state.messages[1].text, "hello");
        assert_eq!(state.last_turn_end_reason.as_deref(), Some("success"));
    }
}
