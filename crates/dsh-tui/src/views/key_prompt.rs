//! Key-entry screen — the mandatory API-key prompt shown at startup when
//! `DEEPSEEK_API_KEY` is not configured. The entered key is never echoed;
//! only a mask renders. Enter confirms (rejected while empty), Esc quits.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// Maximum accepted key length (chars); DeepSeek keys are ~35 chars.
pub const KEY_MAX_CHARS: usize = 256;

/// What one key press asked the screen to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPromptAction {
    /// Keep editing.
    None,
    /// Enter: take the entered key.
    Confirm,
    /// Esc: abort startup.
    Cancel,
}

/// The key-entry screen model: the hidden input plus a transient error note.
#[derive(Debug, Default)]
pub struct KeyPromptView {
    input: String,
    error: Option<String>,
}

impl KeyPromptView {
    /// Feeds one key press; `KeyEventKind::Press` filtering is the caller's
    /// job (Windows sends Release/Repeat events too).
    pub fn feed(&mut self, key: KeyEvent) -> KeyPromptAction {
        match key.code {
            KeyCode::Enter => {
                if self.input.is_empty() {
                    self.error = Some("key must not be empty".into());
                    KeyPromptAction::None
                } else {
                    KeyPromptAction::Confirm
                }
            }
            KeyCode::Esc => KeyPromptAction::Cancel,
            KeyCode::Backspace => {
                self.input.pop();
                KeyPromptAction::None
            }
            KeyCode::Char(c) => {
                if self.input.chars().count() < KEY_MAX_CHARS {
                    self.input.push(c);
                }
                KeyPromptAction::None
            }
            _ => KeyPromptAction::None,
        }
    }

    /// Takes the entered key, clearing the screen for reuse.
    pub fn take(&mut self) -> String {
        self.error = None;
        std::mem::take(&mut self.input)
    }

    /// Renders the centered prompt: title, hint, the masked input line, and
    /// the action legend (or the error note).
    pub fn render(&self, area: Rect, buf: &mut Buffer, theme: &crate::theme::ThemeCtx) {
        use crate::theme::Role;
        let width = area.width as usize;
        let title = Span::styled(
            "DeepSeek API key required",
            Style::default()
                .fg(theme.color(Role::Text))
                .add_modifier(Modifier::BOLD),
        );
        let hint = Span::styled(
            "DEEPSEEK_API_KEY is not set — paste your key (hidden, this run only)",
            Style::default().fg(theme.color(Role::Dim)),
        );
        let mask = Span::styled(
            format!(
                "[ {} ]",
                masked(&self.input, width.saturating_sub(6).max(4))
            ),
            Style::default().fg(theme.color(Role::Text)),
        );
        let legend = match &self.error {
            Some(note) => Span::styled(
                format!("{note} — Esc quits"),
                Style::default().fg(theme.color(Role::Warning)),
            ),
            None => Span::styled(
                "Enter confirms · Esc quits",
                Style::default().fg(theme.color(Role::Dim)),
            ),
        };
        let rows = [title, hint, mask, legend];
        let start = (area.height as usize).saturating_sub(rows.len()) / 2;
        for (offset, row) in rows.iter().enumerate() {
            let x = (width.saturating_sub(row.content.chars().count())) / 2;
            let y = (start + offset) as u16;
            if y < area.height {
                buf.set_string(x as u16, y, row.content.as_ref(), row.style);
            }
        }
    }
}

/// Masks the input for display: every visible char becomes `•`, capped at
/// `max` columns.
fn masked(input: &str, max: usize) -> String {
    if input.is_empty() {
        return "…".to_string();
    }
    let count = input.chars().count().min(max.saturating_sub(1));
    "•".repeat(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn theme() -> crate::theme::ThemeCtx {
        crate::theme::ThemeCtx {
            mode: crate::theme::ThemeMode::Dark,
            no_color: false,
        }
    }

    fn rendered(view: &KeyPromptView, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| view.render(frame.area(), frame.buffer_mut(), &theme()))
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height as usize)
            .map(|row| {
                (0..buf.area.width as usize)
                    .map(|col| buf[(col as u16, row as u16)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn mask_hides_every_character_and_caps_width() {
        assert_eq!(masked("abc", 10), "•••");
        assert_eq!(masked("", 10), "…");
        assert_eq!(masked("abcdefgh", 4), "•••", "reserves the closing bracket");
    }

    #[test]
    fn feed_appends_backspaces_and_confirms() {
        let mut view = KeyPromptView::default();
        assert_eq!(view.feed(key(KeyCode::Char('s'))), KeyPromptAction::None);
        assert_eq!(view.feed(key(KeyCode::Char('k'))), KeyPromptAction::None);
        assert_eq!(view.feed(key(KeyCode::Backspace)), KeyPromptAction::None);
        assert_eq!(view.take(), "s");
        view.feed(key(KeyCode::Char('x')));
        assert_eq!(view.feed(key(KeyCode::Enter)), KeyPromptAction::Confirm);
        assert_eq!(view.take(), "x");
    }

    #[test]
    fn empty_enter_is_rejected_with_a_note_and_esc_cancels() {
        let mut view = KeyPromptView::default();
        assert_eq!(view.feed(key(KeyCode::Enter)), KeyPromptAction::None);
        let text = rendered(&view, 80, 10);
        assert!(text.contains("must not be empty"), "{text:?}");
        assert_eq!(view.feed(key(KeyCode::Esc)), KeyPromptAction::Cancel);
    }

    #[test]
    fn input_is_capped_at_key_max_chars() {
        let mut view = KeyPromptView::default();
        for _ in 0..(KEY_MAX_CHARS + 10) {
            view.feed(key(KeyCode::Char('x')));
        }
        assert_eq!(view.input.chars().count(), KEY_MAX_CHARS);
    }

    #[test]
    fn render_shows_prompt_and_masked_input() {
        let mut view = KeyPromptView::default();
        for ch in "sk-abc".chars() {
            view.feed(key(KeyCode::Char(ch)));
        }
        let text = rendered(&view, 80, 10);
        assert!(text.contains("DeepSeek API key required"), "{text:?}");
        assert!(text.contains("[ •••••• ]"), "masked line: {text:?}");
        assert!(!text.contains("sk-abc"), "the raw key must never render");
        assert!(text.contains("Enter confirms"), "{text:?}");
    }
}
