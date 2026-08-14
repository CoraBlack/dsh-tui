//! Renderable views over the fold state.
//!
//! Each view is a pure function of (state, frame area) drawing into the
//! Ratatui buffer; views hold no protocol or process logic.

pub mod approval;
pub mod conversation;
pub mod hint;
pub mod input;
pub mod key_prompt;
pub mod question_panel;
pub mod session_list;
pub mod statusbar;

pub use approval::ApprovalPanel;
pub use conversation::ConversationView;
pub use hint::CommandHint;
pub use input::InputView;
pub use key_prompt::{KeyPromptAction, KeyPromptView};
pub use question_panel::QuestionPanelView;
pub use session_list::SessionListView;
pub use statusbar::StatusBar;
