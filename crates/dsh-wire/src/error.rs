use serde_json::Value;
use thiserror::Error;

/// Errors produced by the wire layer (transport, framing, JSON-RPC).
#[derive(Debug, Error)]
pub enum WireError {
    /// The underlying byte stream ended or the peer detached.
    #[error("transport closed")]
    TransportClosed,
    /// The peer was explicitly closed; no further requests are accepted.
    #[error("peer closed")]
    Closed,
    /// An I/O error on the transport.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// A request elapsed its configured bound.
    #[error("request timed out after {0:?}")]
    Timeout(std::time::Duration),
    /// A JSON-RPC error response; preserves the wire `code` and optional `data`.
    #[error("json-rpc error {code}: {message}")]
    JsonRpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    /// A response outside the documented protocol.
    #[error("protocol violation: {0}")]
    Protocol(String),
}

impl WireError {
    /// The JSON-RPC `-32601` method-not-found code, produced by the server for
    /// methods the runtime does not implement (the capability fallback path).
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// The JSON-RPC `-32603` internal-error code used for handler rejections.
    pub const INTERNAL_ERROR: i64 = -32603;

    pub fn method_not_found() -> Self {
        WireError::JsonRpc {
            code: Self::METHOD_NOT_FOUND,
            message: "method not found".to_string(),
            data: None,
        }
    }
}
