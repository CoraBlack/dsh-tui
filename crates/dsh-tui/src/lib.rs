//! dsh-tui — the Ratatui interface layer of the dsh TUI client.
//!
//! Scaffolded in M0; the conversation view, input area, status bar, session
//! list, and approval panel land in M1–M4. Rendering reads the fold state
//! from `dsh-client`; this crate holds no protocol or process logic.

pub const NAME: &str = "dsh-tui";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
