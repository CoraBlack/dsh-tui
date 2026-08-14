//! Question panel — renders the first pending ask-user interaction and lets
//! the user select options with j/k (single-select) or space (multi-select)
//! and submit with Enter.

use dsh_client::PendingQuestion;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};

/// The ask-user overlay model: the pending interaction plus local selection.
#[derive(Debug, Default)]
pub struct QuestionPanelView {
    /// The interaction being answered; `None` hides the panel.
    pub pending: Option<PendingQuestion>,
    /// Selected option indices per question (multi-select support).
    selected: Vec<Vec<usize>>,
    /// Cursor position: `(question_index, option_index)`.
    cursor: (usize, usize),
}

impl QuestionPanelView {
    /// Replaces the pending interaction (or clears it when none is pending).
    pub fn set_pending(&mut self, pending: Option<PendingQuestion>) {
        let question_count = pending.as_ref().map(|p| p.questions.len()).unwrap_or(0);
        self.pending = pending;
        self.selected = (0..question_count).map(|_| Vec::new()).collect();
        self.cursor = (0, 0);
    }

    /// Moves the cursor by `(dq, do)`; returns false at the bounds (no move).
    pub fn move_cursor(&mut self, dq: isize, do_: isize) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        if pending.questions.is_empty() {
            return false;
        }
        let (q, o) = self.cursor;
        let q_target = q as isize + dq;
        if q_target < 0 || q_target >= pending.questions.len() as isize {
            return false;
        }
        let q_next = q_target as usize;
        let option_len = pending.questions[q_next].options.len();
        if option_len == 0 {
            self.cursor = (q_next, 0);
            return true;
        }
        let o_target = o as isize + do_;
        if o_target < 0 || o_target >= option_len as isize {
            return false;
        }
        self.cursor = (q_next, o_target as usize);
        true
    }

    /// Toggles the option under the cursor (multi-select questions only).
    pub fn toggle_cursor(&mut self) {
        let Some(pending) = &self.pending else {
            return;
        };
        let (q, o) = self.cursor;
        if pending.questions[q].options.is_empty() {
            return;
        }
        let set = &mut self.selected[q];
        if let Some(position) = set.iter().position(|i| *i == o) {
            set.remove(position);
        } else {
            if !pending.questions[q].multi_select {
                set.clear();
            }
            set.push(o);
        }
    }

    /// The question index the cursor is on, for single-select defaulting.
    pub fn cursor_question(&self) -> usize {
        self.cursor.0
    }

    /// Builds the answer payload for the pending interaction, with the given
    /// free-text per question (empty means no custom text).
    pub fn answers(&self, custom: &[String]) -> Vec<(String, Vec<String>, Option<String>)> {
        let Some(pending) = &self.pending else {
            return Vec::new();
        };
        pending
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let selected = if self.selected[index].is_empty() && !question.multi_select {
                    // Single-select with no explicit choice: default to the
                    // cursor's option so Enter always answers.
                    let (q, o) = self.cursor;
                    if q == index {
                        question
                            .options
                            .get(o)
                            .map(|opt| vec![opt.label.clone()])
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                } else {
                    self.selected[index]
                        .iter()
                        .filter_map(|i| question.options.get(*i))
                        .map(|o| o.label.clone())
                        .collect()
                };
                let text = custom.get(index).cloned().unwrap_or_default();
                (
                    question.id.clone(),
                    selected,
                    if text.is_empty() { None } else { Some(text) },
                )
            })
            .collect()
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        let Some(pending) = &self.pending else {
            return;
        };
        let mut lines = Vec::new();
        for (q_index, question) in pending.questions.iter().enumerate() {
            let marker = if q_index == self.cursor.0 { "▶" } else { " " };
            lines.push(Line::from(Span::styled(
                format!(
                    " {marker} {}",
                    crate::sanitize::sanitize(&question.question)
                ),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));
            if let Some(detail) = &question.detail {
                lines.push(Line::from(Span::styled(
                    format!("   {}", crate::sanitize::sanitize(detail)),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            for (o_index, option) in question.options.iter().enumerate() {
                let selected = self.selected[q_index].contains(&o_index);
                let cursor = q_index == self.cursor.0 && o_index == self.cursor.1;
                let check = if selected { "☑" } else { "☐" };
                let style = if cursor {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else if selected {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default()
                };
                lines.push(Line::from(Span::styled(
                    format!(
                        "   {check} {}{}",
                        crate::sanitize::sanitize(&option.label),
                        if cursor { " ◀" } else { "" }
                    ),
                    style,
                )));
            }
        }
        lines.push(Line::from(Span::styled(
            " j/k move · Enter submit · space toggle (multi)",
            Style::default().fg(Color::DarkGray),
        )));
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" question "))
            .render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_client::{QuestionItem, QuestionOption};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn option(label: &str) -> QuestionOption {
        QuestionOption {
            label: label.into(),
            description: None,
        }
    }

    fn question(id: &str, text: &str, options: Vec<QuestionOption>, multi: bool) -> QuestionItem {
        QuestionItem {
            id: id.into(),
            question: text.into(),
            detail: None,
            header: None,
            options,
            multi_select: multi,
        }
    }

    fn pending(questions: Vec<QuestionItem>) -> PendingQuestion {
        PendingQuestion {
            ask_id: "tui-q-1".into(),
            questions,
        }
    }

    fn render(view: &mut QuestionPanelView, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                view.render(frame.area(), frame.buffer_mut());
            })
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
    fn empty_panel_renders_nothing() {
        let mut view = QuestionPanelView::default();
        let text = render(&mut view, 80, 5);
        assert!(text.trim().is_empty(), "{text:?}");
    }

    #[test]
    fn renders_questions_and_options() {
        let mut view = QuestionPanelView::default();
        view.set_pending(Some(pending(vec![question(
            "q1",
            "Which provider?",
            vec![option("a"), option("b")],
            false,
        )])));
        let text = render(&mut view, 80, 6);
        assert!(text.contains("Which provider?"), "{text:?}");
        assert!(text.contains("a"), "{text:?}");
        assert!(text.contains("b"), "{text:?}");
        assert!(text.contains("j/k move"), "{text:?}");
    }

    #[test]
    fn single_select_defaults_to_cursor_on_enter() {
        let mut view = QuestionPanelView::default();
        view.set_pending(Some(pending(vec![question(
            "q1",
            "Which?",
            vec![option("a"), option("b")],
            false,
        )])));
        assert_eq!(view.cursor_question(), 0);
        let answers = view.answers(&["".into()]);
        assert_eq!(answers[0].0, "q1");
        assert_eq!(answers[0].1, vec!["a"], "defaults to cursor option");
        view.move_cursor(0, 1);
        let answers = view.answers(&["".into()]);
        assert_eq!(answers[0].1, vec!["b"]);
    }

    #[test]
    fn multi_select_toggles_and_custom_text_flows() {
        let mut view = QuestionPanelView::default();
        view.set_pending(Some(pending(vec![question(
            "q1",
            "Pick many?",
            vec![option("a"), option("b"), option("c")],
            true,
        )])));
        view.toggle_cursor();
        view.move_cursor(0, 1);
        view.toggle_cursor();
        let answers = view.answers(&["other".into()]);
        assert_eq!(answers[0].1, vec!["a", "b"]);
        assert_eq!(answers[0].2.as_deref(), Some("other"));
        // Untoggle removes: cursor is on b — toggle again.
        view.toggle_cursor();
        let answers = view.answers(&["".into()]);
        assert_eq!(answers[0].1, vec!["a"]);
        assert_eq!(answers[0].2, None);
    }

    #[test]
    fn cursor_moves_are_bounded() {
        let mut view = QuestionPanelView::default();
        view.set_pending(Some(pending(vec![
            question("q1", "One?", vec![option("a")], false),
            question("q2", "Two?", vec![option("x"), option("y")], false),
        ])));
        assert!(view.move_cursor(1, 0));
        assert_eq!(view.cursor_question(), 1);
        assert!(!view.move_cursor(1, 0), "bottom clamp");
        assert!(view.move_cursor(-1, 0));
        assert_eq!(view.cursor_question(), 0);
    }
}
