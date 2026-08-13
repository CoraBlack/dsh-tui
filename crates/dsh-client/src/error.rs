use dsh_wire::WireError;
use thiserror::Error;

/// Errors produced by the client layer (launch, handshake, runtime lifecycle).
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("wire error: {0}")]
    Wire(#[from] WireError),
    /// The runtime could not be located or launched.
    #[error("runtime launch: {0}")]
    Launch(String),
    /// The `initialize` handshake failed after the retry budget was spent.
    #[error("handshake: {0}")]
    Handshake(String),
    /// The runtime process exited while the client was using it.
    #[error("runtime exited with {status}; stderr tail: {stderr_tail}")]
    RuntimeExited { status: String, stderr_tail: String },
    /// A protocol method the connected runtime does not implement (M2/M3
    /// extension on a pre-extension runtime).
    #[error("unsupported by this runtime: {0}")]
    Unsupported(&'static str),
}
