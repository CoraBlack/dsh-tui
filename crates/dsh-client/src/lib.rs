//! dsh-client — drives a dsh SDK runtime subprocess over stdio JSON-RPC.
//!
//! Mirrors the role of `@deepseek-ai/dsh-sdk-client` in Rust: spawn the
//! runtime (`dsh-jsonrpc-agent` bin + cordis.yml), perform the `initialize`
//! handshake (with one reap-and-retry), send prompts, stream typed client
//! events, and dispose the child through the shutdown → stdin-EOF → SIGTERM →
//! SIGKILL ladder. M2/M3 extension methods (`cancel`, `answerInteraction`,
//! session list/read/resume) land on this client when the wire extension ships
//! in the vendored harness.

pub mod bridge;
pub mod client;
pub mod error;
pub mod launcher;
pub mod process;
pub mod session;
pub mod session_store;

pub use bridge::{
    answer_approval, get_json, list_sessions, post_json, read_session_log, BridgeError,
    SessionListResponse, SessionLogResponse, SessionSummary,
};
pub use client::{ClientEvent, HarnessClient, InitOptions};
pub use error::ClientError;
pub use launcher::{discover_runtime, RuntimeSpec};
pub use session::{
    MessageView, SessionState, StreamingState, ToolCallView, TuiApprovalRequestView,
};
pub use session_store::SessionStore;
