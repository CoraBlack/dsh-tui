//! Input view — the multi-line prompt editor (tui-textarea), with submit
//! extraction and history navigation. Key routing (Enter sends, Alt+Enter
//! newlines) lives in the keybindings module; this view only edits text.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders, Widget};
use tui_textarea::{Input, TextArea};

/// Maximum number of submitted prompts kept in history.
pub const HISTORY_MAX: usize = 100;

/// The prompt editor plus its submission history.
pub struct InputView {
    textarea: TextArea<'static>,
    history: Vec<String>,
    /// Position in history while navigating; `None` means the live buffer.
    history_index: Option<usize>,
}

impl Default for InputView {
    fn default() -> Self {
        Self::new()
    }
}

impl InputView {
    pub fn new() -> Self {
        let mut textarea = TextArea::default();
        textarea.set_placeholder_text("message — Enter sends, Alt+Enter newline");
        textarea.set_block(Block::default().borders(Borders::ALL).title(" input "));
        InputView {
            textarea,
            history: Vec::new(),
            history_index: None,
        }
    }

    /// Whether the buffer holds no text.
    pub fn is_empty(&self) -> bool {
        self.textarea.is_empty()
    }

    /// The buffer's current text (multi-line joined with newlines).
    pub fn text(&self) -> String {
        self.textarea.lines().join("\n")
    }

    /// Feeds one crossterm event into the editor. Returns whether the editor
    /// consumed it (all non-resize events are consumed).
    pub fn feed(&mut self, event: &crossterm::event::Event) -> bool {
        let crossterm::event::Event::Key(key) = event else {
            return false;
        };
        // A `Enter` without Alt submits instead of inserting a newline; the
        // caller routes that key before feeding. Everything else goes to the
        // editor.
        let input = Input::from(*key);
        let consumed = self.textarea.input(input);
        if consumed {
            // Editing the live buffer leaves history navigation.
            self.history_index = None;
        }
        consumed
    }

    /// Takes the buffer as a submitted prompt, clears the editor, and pushes
    /// the prompt into history. Returns `None` when the buffer is empty.
    pub fn submit(&mut self) -> Option<String> {
        let text = self.textarea.lines().join("\n");
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        self.textarea.select_all();
        self.textarea.delete_char();
        self.history_index = None;
        if self.history.last().map(String::as_str) != Some(trimmed.as_str()) {
            self.history.push(trimmed.clone());
            if self.history.len() > HISTORY_MAX {
                self.history.remove(0);
            }
        }
        Some(trimmed)
    }

    /// Navigates to the previous history entry (older). Returns `false` when
    /// already at the oldest entry or history is empty.
    pub fn history_prev(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        let index = match self.history_index {
            None => self.history.len() - 1,
            Some(0) => return false,
            Some(i) => i - 1,
        };
        self.set_history_entry(index);
        true
    }

    /// Navigates to the next history entry (newer). Returns `false` when
    /// already at the live buffer.
    pub fn history_next(&mut self) -> bool {
        let Some(index) = self.history_index else {
            return false;
        };
        if index + 1 >= self.history.len() {
            self.history_index = None;
            self.textarea = TextArea::default();
            self.textarea
                .set_placeholder_text("message — Enter sends, Alt+Enter newline");
            self.textarea
                .set_block(Block::default().borders(Borders::ALL).title(" input "));
            return true;
        }
        self.set_history_entry(index + 1);
        true
    }

    /// Renders the editor into `area`.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        Widget::render(&self.textarea, area, buf);
    }

    fn set_history_entry(&mut self, index: usize) {
        let entry = &self.history[index];
        let mut textarea = TextArea::from(entry.lines().map(str::to_string).collect::<Vec<_>>());
        textarea.set_placeholder_text("message — Enter sends, Alt+Enter newline");
        textarea.set_block(Block::default().borders(Borders::ALL).title(" input "));
        self.textarea = textarea;
        self.history_index = Some(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn key(code: KeyCode) -> crossterm::event::Event {
        crossterm::event::Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn alt_enter() -> crossterm::event::Event {
        crossterm::event::Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT))
    }

    fn type_text(view: &mut InputView, text: &str) {
        for ch in text.chars() {
            view.feed(&key(KeyCode::Char(ch)));
        }
    }

    fn buffer_lines(buf: &Buffer) -> Vec<String> {
        let width = buf.area.width as usize;
        (0..buf.area.height as usize)
            .map(|row| {
                (0..width)
                    .map(|col| buf[(col as u16, row as u16)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    fn render(view: &mut InputView, width: u16, height: u16) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                view.render(frame.area(), frame.buffer_mut());
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        buffer_lines(&buf)
    }

    #[test]
    fn typing_appends_and_feed_consumes() {
        let mut view = InputView::new();
        type_text(&mut view, "hello");
        assert_eq!(view.textarea.lines(), &["hello"]);
        assert!(!view.is_empty());
    }

    #[test]
    fn alt_enter_inserts_a_newline() {
        let mut view = InputView::new();
        type_text(&mut view, "line1");
        assert!(view.feed(&alt_enter()));
        type_text(&mut view, "line2");
        assert_eq!(view.textarea.lines(), &["line1", "line2"]);
    }

    #[test]
    fn submit_extracts_clears_and_keeps_history() {
        let mut view = InputView::new();
        type_text(&mut view, "first prompt");
        let submitted = view.submit().expect("submitted prompt");
        assert_eq!(submitted, "first prompt");
        assert!(view.is_empty(), "buffer must clear after submit");
        type_text(&mut view, "second prompt");
        assert_eq!(view.submit().as_deref(), Some("second prompt"));
        assert_eq!(view.history.len(), 2);
    }

    #[test]
    fn empty_submit_returns_none_and_does_not_pollute_history() {
        let mut view = InputView::new();
        assert!(view.submit().is_none());
        type_text(&mut view, "   ");
        assert!(
            view.submit().is_none(),
            "whitespace-only submit is rejected"
        );
        assert!(view.history.is_empty());
    }

    #[test]
    fn history_navigation_restores_entries() {
        let mut view = InputView::new();
        type_text(&mut view, "one");
        view.submit();
        type_text(&mut view, "two");
        view.submit();
        assert!(view.history_prev(), "first prev");
        assert_eq!(view.textarea.lines(), &["two"]);
        assert!(view.history_prev(), "second prev");
        assert_eq!(view.textarea.lines(), &["one"]);
        assert!(!view.history_prev(), "already at oldest");
        assert!(view.history_next(), "back to two");
        assert_eq!(view.textarea.lines(), &["two"]);
        assert!(view.history_next(), "back to live buffer");
        assert!(view.is_empty());
        assert!(!view.history_next(), "live buffer is the end");
    }

    #[test]
    fn duplicate_submits_are_not_duplicated_in_history() {
        let mut view = InputView::new();
        type_text(&mut view, "same");
        view.submit();
        type_text(&mut view, "same");
        view.submit();
        assert_eq!(view.history.len(), 1);
    }

    #[test]
    fn renders_typed_text_and_placeholder() {
        let mut view = InputView::new();
        let lines = render(&mut view, 60, 3);
        let joined = lines.join("\n");
        assert!(
            joined.contains("message — Enter sends"),
            "placeholder missing: {joined:?}"
        );
        type_text(&mut view, "typed");
        let lines = render(&mut view, 60, 3);
        assert!(lines.join("\n").contains("typed"), "typed text missing");
    }
}
