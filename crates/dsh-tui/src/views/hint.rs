//! Command hint — the one-line live feedback shown above the input while
//! the user types a `/`-prefixed command: matching command lines, or an
//! "unknown command" warning when nothing matches.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::commands::suggest;

/// Renders the hint for the current input text; renders nothing for plain
/// text input.
#[derive(Debug, Default)]
pub struct CommandHint;

impl CommandHint {
    pub fn render(&self, input_text: &str, area: Rect, buf: &mut Buffer) {
        let Some(matches) = suggest(input_text) else {
            return;
        };
        let line = if matches.is_empty() {
            Line::from(vec![Span::styled(
                " unknown command — /help for commands ",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )])
        } else {
            let text = matches.join("   ");
            Line::from(vec![Span::styled(
                format!(" {text} "),
                Style::default().fg(Color::Cyan),
            )])
        };
        Paragraph::new(line).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render_hint(text: &str, width: u16) -> String {
        let backend = TestBackend::new(width, 1);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                CommandHint.render(text, frame.area(), frame.buffer_mut());
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.width as usize)
            .map(|col| buf[(col as u16, 0)].symbol())
            .collect()
    }

    #[test]
    fn plain_text_renders_nothing() {
        assert!(render_hint("hello", 80).trim().is_empty());
        assert!(render_hint("", 80).trim().is_empty());
    }

    #[test]
    fn slash_renders_all_commands() {
        let text = render_hint("/", 80);
        assert!(text.contains("/help"));
        assert!(text.contains("/policy never"));
    }

    #[test]
    fn prefix_filters_the_hint() {
        let text = render_hint("/p", 80);
        assert!(text.contains("/policy ask"));
        assert!(!text.contains("/help"));
    }

    #[test]
    fn unknown_prefix_warns() {
        let text = render_hint("/zzz", 80);
        assert!(text.contains("unknown command"), "{text:?}");
    }
}
