//! dsh-wire — wire mirror of the dsh SDK JSON-RPC protocol.
//!
//! Mirrors `packages/sdk/protocol` from the vendored harness: the named wire
//! types, the newline-delimited JSON-RPC 2.0 transport, and a JSON-RPC peer
//! with request/response correlation, notification dispatch, and the
//! server-to-client request responder surface (used by the M2 interaction
//! extension). This crate is pure protocol: no process management, no UI.
//!
//! Unknown `session.event` kinds never fail deserialization: the envelope
//! keeps `data` as raw JSON and the fold layer (dsh-client) applies the
//! harness rule — an unrecognized required event refuses reconstruction,
//! an unrecognized `ignorable` event is skipped.

pub mod error;
pub mod jsonrpc;
pub mod transport;
pub mod types;

pub use error::WireError;
pub use jsonrpc::{InboundRequest, Notification, Peer};
pub use types::*;
