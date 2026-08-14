//! dsh-tui — the Ratatui interface layer of the dsh TUI client.
//!
//! Scaffolded in M0; the app state machine lands in M1-3, the conversation
//! view, input area, and status bar in M1-4..M1-6, the session list and
//! approval panel in M3/M4. Rendering reads the fold state from `dsh-client`;
//! this crate holds no protocol or process logic.

pub mod app;
pub mod commands;
pub mod keys;
pub mod markdown;
pub mod sanitize;
pub mod theme;
pub mod tui_config;
pub mod views;

pub use app::{App, AppState, InterruptAction, LoopEvent};
pub use commands::{parse_command, suggest, Command, COMMAND_LINES};
pub use keys::{map_event, map_key, Action};
pub use sanitize::sanitize;
pub use theme::{resolve, Role, ThemeCtx, ThemeMode};
pub use tui_config::TuiConfig;
pub use views::{KeyPromptAction, KeyPromptView};

pub const NAME: &str = "dsh-tui";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
