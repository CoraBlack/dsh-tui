//! Named wire types mirroring `packages/sdk/protocol/src/types.ts` and the
//! session/LLM vocabularies it imports (`SessionEvent`, `ContentBlock`).
//!
//! Field names follow the TypeScript originals via camelCase renames; unknown
//! `session.event` kinds are preserved as raw JSON (`data: Value`) so the
//! envelope never fails to deserialize. New request/notification shapes from
//! the M2/M3 protocol extensions land here first.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Parameters for the process-wide SDK handshake.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitializeParams {
    /// Working directory recorded on every SDK-created session's header.
    pub cwd: String,
    /// Provider route every SDK-created agent runs on.
    pub provider: String,
    /// Model name every SDK-created agent runs on.
    pub model: String,
    /// Optional positive output-token cap inherited by SDK-created agents.
    #[serde(skip_serializing_if = "Option::is_none", rename = "maxTokens")]
    pub max_tokens: Option<u64>,
}

/// Wire-stable server identity returned by initialization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
}

/// Wire result of `initialize`.
///
/// `capabilities` is the M2 extension (advertised extension methods); the
/// field is optional on the wire and defaults to empty so pre-extension
/// runtimes deserialize cleanly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitializeResult {
    #[serde(rename = "serverInfo")]
    pub server_info: ServerInfo,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// One user turn on one SDK session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPromptParams {
    /// The SDK-side session id; an unknown id lazily creates the agent+session pair.
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// The prompt content blocks, sent verbatim as the user message.
    #[serde(rename = "contentBlocks")]
    pub content_blocks: Vec<ContentBlock>,
}

/// Durable enqueue receipt for one prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPromptResult {
    /// Identity of the queued user message.
    #[serde(rename = "messageId")]
    pub message_id: String,
}

/// Whole-agent lifecycle state for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Idle,
    Running,
}

impl std::fmt::Display for SessionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionStatus::Idle => write!(f, "idle"),
            SessionStatus::Running => write!(f, "running"),
        }
    }
}

/// `session.event` payload: one session-log event, streamed as it is recorded.
#[derive(Debug, Clone, Deserialize)]
pub struct SessionEventNotification {
    /// Session the event belongs to (every session in the runtime, not only SDK-created ones).
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// The full session-log event envelope.
    pub event: SessionEvent,
}

/// `session.status` payload: whole-agent lifecycle state for one session.
#[derive(Debug, Clone, Deserialize)]
pub struct SessionStatusNotification {
    /// Session whose live agent changed status.
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// The whole-agent state after the transition.
    pub status: SessionStatus,
}

/// `subagent.started` payload: an in-runtime child session was created.
#[derive(Debug, Clone, Deserialize)]
pub struct SubagentStartedNotification {
    /// The delegating session.
    #[serde(rename = "parentSessionId")]
    pub parent_session_id: String,
    /// The new child session.
    #[serde(rename = "childSessionId")]
    pub child_session_id: String,
}

/// `subagent.finished` payload: an in-process subagent run ended.
#[derive(Debug, Clone, Deserialize)]
pub struct SubagentFinishedNotification {
    /// Subagent provider name that ran the child.
    pub provider: String,
    /// The child agent's id (equals `childSessionId` for local runs).
    #[serde(rename = "agentId")]
    pub agent_id: String,
    /// The delegating session.
    #[serde(rename = "parentSessionId")]
    pub parent_session_id: String,
    /// The child session.
    #[serde(rename = "childSessionId")]
    pub child_session_id: String,
    /// Deployment-mapped run outcome (`ok` | `error`).
    pub status: String,
    /// The provider-reported stop reason.
    #[serde(rename = "stopReason")]
    pub stop_reason: String,
    /// The child's selected assistant output; absent when the child produced none.
    #[serde(default, rename = "lastAssistantMessage")]
    pub last_assistant_message: Option<Vec<ContentBlock>>,
}

/// How a session event entered the ordered surface (`"append"` or a
/// positional `{op:"replace",start,end}`).
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum SurfaceOp {
    Append,
    Replace { op: String, start: u64, end: u64 },
}

impl<'de> Deserialize<'de> for SurfaceOp {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Untagged unit variants only match `null`, so the string form needs
        // a manual impl: `"append"` or `{op:"replace",start,end}`.
        let v = Value::deserialize(d)?;
        match v {
            Value::String(s) if s == "append" => Ok(SurfaceOp::Append),
            Value::Object(o) => {
                let op = o.get("op").and_then(|x| x.as_str()).unwrap_or("");
                if op == "replace" {
                    let start = o.get("start").and_then(|x| x.as_u64()).unwrap_or(0);
                    let end = o.get("end").and_then(|x| x.as_u64()).unwrap_or(0);
                    Ok(SurfaceOp::Replace {
                        op: op.to_string(),
                        start,
                        end,
                    })
                } else {
                    Err(serde::de::Error::custom("surfaceOp: unknown op"))
                }
            }
            _ => Err(serde::de::Error::custom(
                "surfaceOp: expected \"append\" or a replace object",
            )),
        }
    }
}

/// One immutable entry in the session log (the `SessionEvent` envelope).
///
/// `data` stays raw JSON so unknown event kinds never break deserialization;
/// typed payload accessors live in dsh-client's fold layer, which applies the
/// harness rule for unrecognized required events (refuse reconstruction).
#[derive(Debug, Clone, Deserialize)]
pub struct SessionEvent {
    /// The event type tag (`user/message`, `assistant/chunk`, …).
    #[serde(rename = "type")]
    pub kind: String,
    /// Monotonic sequence number within the session.
    pub seq: u64,
    /// Unix epoch milliseconds.
    pub time: u64,
    /// The event payload — raw JSON until the fold layer parses a known kind.
    #[serde(default)]
    pub data: Value,
    /// How this event entered the surface; present only on surface events.
    #[serde(default, rename = "surfaceOp")]
    pub surface_op: Option<SurfaceOp>,
    /// Seqs of earlier events this event cites as sources.
    #[serde(default, rename = "sourceEventSeqs")]
    pub source_event_seqs: Option<Vec<u64>>,
    /// `true` means a reader may skip this event when it does not recognize
    /// `kind`; absent means required (refuse to reconstruct instead of
    /// silently dropping).
    #[serde(default)]
    pub ignorable: Option<bool>,
}

/// A content block in a message (`ContentBlockMap` from `dsh-llm`).
///
/// Merge-extensible on the wire: unknown `type` tags fail deserialization
/// here; the fold layer parses message payloads tolerantly (raw-JSON
/// fallback) so a future block type degrades to opaque content instead of
/// breaking the client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "reasoning")]
    Reasoning { text: String },
    #[serde(rename = "image")]
    Image { attachment: Value },
    #[serde(rename = "tool-call")]
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
    #[serde(rename = "tool-result")]
    ToolResult {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        content: Vec<ContentBlock>,
        #[serde(default, rename = "isError")]
        is_error: Option<bool>,
    },
}

impl ContentBlock {
    /// The visible text of a `text` block.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            ContentBlock::Text { text } => Some(text),
            _ => None,
        }
    }
}

/// The shared message representation (`Message` from `dsh-llm`), as carried
/// inside `assistant/message` events. `source` stays raw JSON — its shape is
/// merge-extensible and not needed for rendering.
#[derive(Debug, Clone, Deserialize)]
pub struct MessageLite {
    pub id: String,
    pub role: String,
    pub content: Vec<ContentBlock>,
    #[serde(default)]
    pub source: Value,
}

impl MessageLite {
    /// Concatenated visible text: top-level `text` blocks plus, recursively,
    /// the text inside `tool-result` blocks (a tool result message carries its
    /// text nested in the block's `content`).
    pub fn text(&self) -> String {
        let mut out = String::new();
        collect_text(&self.content, &mut out);
        out
    }
}

/// Appends the visible text of `blocks`: `text` blocks verbatim, `tool-result`
/// blocks recursed into their nested content. Reasoning and tool-call blocks
/// contribute nothing.
fn collect_text(blocks: &[ContentBlock], out: &mut String) {
    for block in blocks {
        match block {
            ContentBlock::Text { text } => out.push_str(text),
            ContentBlock::ToolResult { content, .. } => collect_text(content, out),
            _ => {}
        }
    }
}

/// `assistant/message` event payload: the assembled message for one step.
#[derive(Debug, Clone, Deserialize)]
pub struct AssistantMessageEventData {
    pub turn: u64,
    pub step: u64,
    pub message: MessageLite,
    #[serde(default)]
    pub usage: Option<Value>,
}

/// One raw streaming chunk emitted by adapters (`StreamChunk` from `dsh-llm`):
/// `block-start`, `text-delta`, `reasoning-delta`, `tool-call-delta`,
/// `block-end`, `usage`, or `finish`. Internally tagged by `type`; an unknown
/// chunk kind fails deserialization and the fold treats it as opaque.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum StreamChunk {
    BlockStart {
        index: u64,
        #[serde(rename = "blockType")]
        block_type: String,
    },
    TextDelta {
        index: u64,
        text: String,
    },
    ReasoningDelta {
        index: u64,
        text: String,
    },
    ToolCallDelta {
        index: u64,
        id: String,
        name: Option<String>,
        #[serde(rename = "argumentsDelta")]
        arguments_delta: String,
    },
    BlockEnd {
        index: u64,
        block: ContentBlock,
    },
    Usage {
        usage: Value,
    },
    Finish {
        /// `FinishReason` is an object union on the wire (e.g.
        /// `{"kind":"stop"}`); kept raw because the union is merge-extensible.
        reason: Value,
        #[serde(default)]
        replay_state: Option<Value>,
    },
}

/// `assistant/chunk` event payload: one raw stream chunk.
#[derive(Debug, Clone, Deserialize)]
pub struct AssistantChunkEventData {
    pub turn: u64,
    pub step: u64,
    pub chunk: StreamChunk,
}

/// `tool/call` event payload.
#[derive(Debug, Clone, Deserialize)]
pub struct ToolCallEventData {
    pub turn: u64,
    pub step: u64,
    #[serde(rename = "callId")]
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

/// The optional internal failure identity on a `tool/result` event.
#[derive(Debug, Clone, Deserialize)]
pub struct ToolErrorData {
    pub name: String,
    pub code: String,
}

/// `tool/result` event payload: the model-facing result plus optional
/// internal failure identity and tool-private `meta`.
#[derive(Debug, Clone, Deserialize)]
pub struct ToolResultEventData {
    pub turn: u64,
    pub step: u64,
    pub message: MessageLite,
    #[serde(default)]
    pub error: Option<ToolErrorData>,
    #[serde(default)]
    pub meta: Option<Value>,
}

/// `turn/start` event payload.
#[derive(Debug, Clone, Deserialize)]
pub struct TurnStartEventData {
    pub turn: u64,
}

/// `turn/end` event payload: closes turn `turn` with its terminal reason.
#[derive(Debug, Clone, Deserialize)]
pub struct TurnEndEventData {
    pub turn: u64,
    /// `TurnEndReason` is an object union on the wire (e.g.
    /// `{"kind":"completed"}`); kept raw because the union is merge-extensible.
    pub reason: Value,
}

impl TurnEndEventData {
    /// The reason's stable `kind` tag when present, else a string reason,
    /// else the raw rendering — a display label, never a closed-union match.
    pub fn reason_label(&self) -> String {
        self.reason
            .get("kind")
            .and_then(|k| k.as_str())
            .map(str::to_string)
            .or_else(|| self.reason.as_str().map(str::to_string))
            .unwrap_or_else(|| self.reason.to_string())
    }
}

/// `step/start` and `step/end` event payload.
#[derive(Debug, Clone, Deserialize)]
pub struct StepEventData {
    pub turn: u64,
    pub step: u64,
}

/// `user/message` event payload: the flat user message itself (`UserMessage`
/// from `dsh-llm` — `{ id, role, content, source }`, NOT wrapped in a
/// `message` field; the wrapper shape only exists on `assistant/message`).
pub type UserMessageEventData = MessageLite;

/// `approval/asked` event payload (declaration-merged by `dsh-user-approval`):
/// one approval request was presented to the answerers. Log-only audit.
#[derive(Debug, Clone, Deserialize)]
pub struct ApprovalAskedEventData {
    pub id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "callId")]
    pub call_id: Option<String>,
    pub reason: Option<String>,
}

/// `approval/decided` event payload (declaration-merged by `dsh-user-approval`):
/// the request's outcome. Log-only audit; the model sees only the tool result.
#[derive(Debug, Clone, Deserialize)]
pub struct ApprovalDecidedEventData {
    pub id: String,
    pub outcome: String,
}

/// `tui/approval-request` event payload (wrapper-owned `tui-bridge` plugin,
/// not part of the vendored vocabulary): the runtime needs a human decision
/// on one approval request. The TUI answers over loopback HTTP at `port`.
#[derive(Debug, Clone, Deserialize)]
pub struct TuiApprovalRequestEventData {
    /// Bridge-minted correlation id for the HTTP answer.
    #[serde(rename = "interactionId")]
    pub interaction_id: String,
    /// The bridge's loopback answer port.
    pub port: u16,
    /// Session whose agent raised the request.
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// The tool the question is about.
    #[serde(rename = "toolName")]
    pub tool_name: String,
    /// The exact tool call being decided, when the asker has one.
    #[serde(rename = "callId")]
    pub call_id: Option<String>,
    /// The asker's human-readable explanation.
    pub reason: Option<String>,
}

/// `tui/bridge-ready` event payload (wrapper-owned `tui-bridge` plugin): the
/// bridge's loopback HTTP port, broadcast once per created session so the TUI
/// can cancel a turn or answer approvals before any request has been raised.
#[derive(Debug, Clone, Deserialize)]
pub struct TuiBridgeReadyEventData {
    /// The bridge's loopback answer port.
    pub port: u16,
    /// The session the port serves.
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

/// `agent/inbox/spliced` event payload (declaration-merged by `dsh-agent`):
/// one mutation of the agent's durable pending-message lists. Known to the
/// fold so the session vocabulary stays complete; not rendered directly.
#[derive(Debug, Clone, Deserialize)]
pub struct InboxSplicedEventData {
    /// Which pending list was spliced (`next-turn` | `next-step`).
    pub target: String,
    /// Index where the splice began.
    pub start: u64,
    #[serde(default, rename = "removedCount")]
    pub removed_count: Option<u64>,
    /// The messages inserted by the splice.
    #[serde(default)]
    pub inserted: Vec<MessageLite>,
    /// `canceled` when the splice cancelled pending work.
    #[serde(default)]
    pub outcome: Option<String>,
}

/// `session/title` event payload (declaration-merged by `dsh-session-title`):
/// latest-wins title snapshot; log-only, never on the model surface.
#[derive(Debug, Clone, Deserialize)]
pub struct SessionTitleEventData {
    /// Normalized non-empty title text.
    pub title: String,
    #[serde(default, rename = "messageSeqs")]
    pub message_seqs: Vec<u64>,
    /// Title origin (`fallback` | provider id | `user`); raw because the
    /// union is merge-extensible.
    #[serde(default)]
    pub source: Value,
}

/// `session/cancel` params (M2 wire extension): cancel the addressed agent's
/// in-flight turn. Idle/unknown sessions are no-ops on the server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCancelParams {
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

/// The JSON-RPC method names the SDK server serves (wire-stable).
pub mod method {
    pub const INITIALIZE: &str = "initialize";
    pub const SESSION_PROMPT: &str = "session/prompt";
    pub const SHUTDOWN: &str = "shutdown";
    pub const SESSION_EVENT: &str = "session.event";
    pub const SESSION_STATUS: &str = "session.status";
    pub const SUBAGENT_STARTED: &str = "subagent.started";
    pub const SUBAGENT_FINISHED: &str = "subagent.finished";
    /// M2 extension methods (absent on pre-extension runtimes).
    pub const SESSION_CANCEL: &str = "session/cancel";
    pub const INTERACTION_ANSWER: &str = "interaction/answer";
    pub const INTERACTION_REQUEST: &str = "interaction/request";
    pub const INTERACTION_CLOSE: &str = "interaction/close";
    /// M3 extension methods.
    pub const SESSION_LIST: &str = "session/list";
    pub const SESSION_READ: &str = "session/read";
    pub const SESSION_RESUME: &str = "session/resume";
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn initialize_params_serialize_camel_case() {
        let p = InitializeParams {
            cwd: "/work".into(),
            provider: "deepseek-official".into(),
            model: "deepseek-v4-flash".into(),
            max_tokens: Some(49_152),
        };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["cwd"], "/work");
        assert_eq!(v["maxTokens"], 49_152);
        assert!(v.get("max_tokens").is_none());
    }

    #[test]
    fn initialize_params_omits_absent_max_tokens() {
        let p = InitializeParams {
            cwd: "/work".into(),
            provider: "deepseek-official".into(),
            model: "deepseek-v4-flash".into(),
            max_tokens: None,
        };
        let v = serde_json::to_value(&p).unwrap();
        assert!(v.get("maxTokens").is_none());
    }

    #[test]
    fn session_event_parses_known_envelope_with_raw_data() {
        let raw = serde_json::json!({
            "type": "assistant/chunk",
            "seq": 3,
            "time": 1750000000000u64,
            "data": { "turn": 1, "step": 1, "chunk": { "type": "text-delta", "index": 0, "text": "hi" } }
        });
        let ev: SessionEvent = serde_json::from_value(raw).unwrap();
        assert_eq!(ev.kind, "assistant/chunk");
        assert_eq!(ev.seq, 3);
        assert_eq!(ev.data["chunk"]["text"], "hi");
        assert!(ev.ignorable.is_none());
        assert!(ev.surface_op.is_none());
    }

    #[test]
    fn session_event_parses_surface_metadata() {
        let raw = serde_json::json!({
            "type": "user/message",
            "seq": 0,
            "time": 1,
            "data": { "id": "m1", "role": "user", "content": [{"type": "text", "text": "hi"}], "source": {"kind": "user"} },
            "surfaceOp": "append",
            "sourceEventSeqs": []
        });
        let ev: SessionEvent = serde_json::from_value(raw).unwrap();
        assert!(matches!(ev.surface_op, Some(SurfaceOp::Append)));
        assert_eq!(ev.source_event_seqs, Some(vec![]));
    }

    #[test]
    fn user_message_payload_is_flat() {
        // The real `user/message` data is the message itself, NOT wrapped in
        // a `message` field (that wrapper only exists on assistant/message).
        let raw = serde_json::json!({
            "id": "u1", "role": "user",
            "content": [{"type": "text", "text": "ping"}],
            "source": {"kind": "user"}
        });
        let data: UserMessageEventData = serde_json::from_value(raw).unwrap();
        assert_eq!(data.id, "u1");
        assert_eq!(data.text(), "ping");
        // The old (wrong) nested shape must not parse as the flat type.
        let nested = serde_json::json!({ "message": { "id": "u1", "role": "user", "content": [], "source": {"kind": "user"} } });
        assert!(serde_json::from_value::<UserMessageEventData>(nested).is_err());
    }

    #[test]
    fn session_event_surface_replace_parses() {
        let raw = serde_json::json!({
            "type": "assistant/message",
            "seq": 5,
            "time": 2,
            "data": { "turn": 1, "step": 1, "message": { "id": "m2", "role": "assistant", "content": [], "source": {"kind": "model", "provider": "p", "model": "m"} } },
            "surfaceOp": { "op": "replace", "start": 1, "end": 2 }
        });
        let ev: SessionEvent = serde_json::from_value(raw).unwrap();
        assert!(matches!(
            ev.surface_op,
            Some(SurfaceOp::Replace {
                start: 1,
                end: 2,
                ..
            })
        ));
    }

    #[test]
    fn unknown_event_kind_never_fails() {
        let raw = serde_json::json!({
            "type": "future/event",
            "seq": 9,
            "time": 3,
            "data": { "anything": [1, 2, 3] },
            "ignorable": true
        });
        let ev: SessionEvent = serde_json::from_value(raw).unwrap();
        assert_eq!(ev.kind, "future/event");
        assert_eq!(ev.ignorable, Some(true));
        assert_eq!(ev.data["anything"][1], 2);
    }

    #[test]
    fn unknown_event_without_ignorable_is_detectable() {
        let raw =
            serde_json::json!({ "type": "future/required", "seq": 10, "time": 4, "data": {} });
        let ev: SessionEvent = serde_json::from_value(raw).unwrap();
        assert_eq!(ev.ignorable, None);
        // The fold layer's job: refuse reconstruction for required-unknown.
    }

    #[test]
    fn content_block_text_roundtrip() {
        let block = ContentBlock::Text { text: "hi".into() };
        let v = serde_json::to_value(&block).unwrap();
        assert_eq!(v, serde_json::json!({ "type": "text", "text": "hi" }));
        let back: ContentBlock = serde_json::from_value(v).unwrap();
        assert_eq!(back.as_text(), Some("hi"));
    }

    #[test]
    fn content_block_tool_result_camel_case() {
        let v = serde_json::json!({
            "type": "tool-result",
            "toolCallId": "c1",
            "content": [{ "type": "text", "text": "ok" }],
            "isError": true
        });
        let block: ContentBlock = serde_json::from_value(v).unwrap();
        match block {
            ContentBlock::ToolResult {
                tool_call_id,
                content,
                is_error,
            } => {
                assert_eq!(tool_call_id, "c1");
                assert_eq!(content.len(), 1);
                assert_eq!(is_error, Some(true));
            }
            other => panic!("unexpected block: {other:?}"),
        }
    }

    #[test]
    fn assistant_message_data_parses() {
        let v = serde_json::json!({
            "turn": 1, "step": 1,
            "message": {
                "id": "m1", "role": "assistant",
                "content": [
                    { "type": "reasoning", "text": "think" },
                    { "type": "text", "text": "answer" }
                ],
                "source": { "kind": "model", "provider": "p", "model": "m" }
            }
        });
        let d: AssistantMessageEventData = serde_json::from_value(v).unwrap();
        assert_eq!(d.message.text(), "answer");
        assert_eq!(d.message.content.len(), 2);
    }

    #[test]
    fn session_status_roundtrip() {
        assert_eq!(
            serde_json::from_str::<SessionStatus>("\"running\"").unwrap(),
            SessionStatus::Running
        );
        assert_eq!(
            serde_json::from_str::<SessionStatus>("\"idle\"").unwrap(),
            SessionStatus::Idle
        );
        assert!(serde_json::from_str::<SessionStatus>("\"bogus\"").is_err());
    }

    #[test]
    fn stream_chunk_variants_parse() {
        let text: StreamChunk =
            serde_json::from_value(json!({"type": "text-delta", "index": 0, "text": "hi"}))
                .unwrap();
        assert!(matches!(text, StreamChunk::TextDelta { text, .. } if text == "hi"));
        let reasoning: StreamChunk =
            serde_json::from_value(json!({"type": "reasoning-delta", "index": 0, "text": "think"}))
                .unwrap();
        assert!(matches!(reasoning, StreamChunk::ReasoningDelta { .. }));
        let tool: StreamChunk = serde_json::from_value(json!({
            "type": "tool-call-delta", "index": 0, "id": "c1", "name": "bash",
            "argumentsDelta": "{\"cmd\":"
        }))
        .unwrap();
        assert!(matches!(tool, StreamChunk::ToolCallDelta { id, .. } if id == "c1"));
        let block_end: StreamChunk = serde_json::from_value(json!({
            "type": "block-end", "index": 0,
            "block": {"type": "text", "text": "done"}
        }))
        .unwrap();
        assert!(matches!(block_end, StreamChunk::BlockEnd { .. }));
        let finish: StreamChunk = serde_json::from_value(json!({
            "type": "finish",
            "reason": {"kind": "stop"}
        }))
        .unwrap();
        assert!(matches!(
            finish,
            StreamChunk::Finish { ref reason, .. } if reason["kind"] == "stop"
        ));
        // Unknown chunk kinds fail loudly; the fold treats them as opaque.
        assert!(serde_json::from_value::<StreamChunk>(json!({"type": "future-chunk"})).is_err());
    }

    #[test]
    fn assistant_chunk_data_parses_typed_chunk() {
        let v = json!({
            "turn": 1, "step": 1,
            "chunk": { "type": "text-delta", "index": 0, "text": "ping" }
        });
        let d: AssistantChunkEventData = serde_json::from_value(v).unwrap();
        assert!(matches!(d.chunk, StreamChunk::TextDelta { text, .. } if text == "ping"));
    }
}
