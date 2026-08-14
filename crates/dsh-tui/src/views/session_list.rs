//! Session list view — the Ctrl+R overlay listing persisted + live sessions
//! with folded titles; j/k navigate, Enter restores, n starts fresh.

use dsh_client::SessionSummary;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, StatefulWidget, Widget};

/// The session list overlay model: the entries plus the cursor.
#[derive(Debug, Default)]
pub struct SessionListView {
    pub sessions: Vec<SessionSummary>,
    pub selected: usize,
}

impl SessionListView {
    pub fn set_sessions(&mut self, sessions: Vec<SessionSummary>) {
        self.sessions = sessions;
        if self.selected >= self.sessions.len() && !self.sessions.is_empty() {
            self.selected = self.sessions.len() - 1;
        }
    }

    /// Moves the cursor; returns false at the ends.
    pub fn move_selection(&mut self, delta: isize) -> bool {
        if self.sessions.is_empty() {
            return false;
        }
        let next = self.selected as isize + delta;
        if next < 0 || next >= self.sessions.len() as isize {
            return false;
        }
        self.selected = next as usize;
        true
    }

    /// The currently selected session, if any.
    pub fn selected_session(&self) -> Option<&SessionSummary> {
        self.sessions.get(self.selected)
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        // The overlay is opaque: ratatui only repaints cells its widgets
        // touch, so without this wipe the conversation painted earlier in
        // the frame would show through every non-item row of the list.
        Clear.render(area, buf);
        let items: Vec<ListItem> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(index, session)| session_item(index, session))
            .collect();
        let list = List::new(items)
            .block(Block::default().borders(Borders::ALL).title(" sessions "))
            .highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            );
        let mut state = ListState::default();
        state.select(if self.sessions.is_empty() {
            None
        } else {
            Some(self.selected)
        });
        StatefulWidget::render(list, area, buf, &mut state);
    }
}

fn session_item(index: usize, session: &SessionSummary) -> ListItem<'static> {
    let title = crate::sanitize::sanitize(session.title.as_deref().unwrap_or("(no title)"));
    let short: String = session.id.chars().take(16).collect();
    let line = Line::from(vec![
        Span::styled(format!(" {index} "), Style::default().fg(Color::DarkGray)),
        Span::styled(
            title,
            Style::default().fg(if session.live {
                Color::Green
            } else {
                Color::White
            }),
        ),
        Span::styled(format!("  {short}"), Style::default().fg(Color::DarkGray)),
        Span::styled(
            if session.live {
                " live"
            } else if session.persisted {
                " persisted"
            } else {
                ""
            },
            Style::default().fg(Color::Cyan),
        ),
    ]);
    ListItem::new(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn summary(id: &str, title: Option<&str>, live: bool) -> SessionSummary {
        SessionSummary {
            id: id.into(),
            created_at: 0,
            live,
            persisted: true,
            title: title.map(str::to_string),
        }
    }

    fn render(view: &mut SessionListView, width: u16, height: u16) -> String {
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
    fn renders_titles_and_liveness() {
        let mut view = SessionListView::default();
        view.set_sessions(vec![
            summary("s1", Some("first session"), true),
            summary("s2", None, false),
        ]);
        let text = render(&mut view, 80, 6);
        assert!(text.contains("first session"), "{text:?}");
        assert!(text.contains("(no title)"), "{text:?}");
        assert!(text.contains("live"), "{text:?}");
        assert!(text.contains("persisted"), "{text:?}");
    }

    #[test]
    fn selection_moves_and_clamps() {
        let mut view = SessionListView::default();
        assert!(!view.move_selection(1), "empty list cannot move");
        view.set_sessions(vec![summary("s1", None, false), summary("s2", None, false)]);
        assert_eq!(view.selected_session().map(|s| s.id.as_str()), Some("s1"));
        assert!(view.move_selection(1));
        assert_eq!(view.selected_session().map(|s| s.id.as_str()), Some("s2"));
        assert!(!view.move_selection(1), "bottom clamp");
        assert!(view.move_selection(-1));
        assert_eq!(view.selected_session().map(|s| s.id.as_str()), Some("s1"));
    }

    #[test]
    fn replacing_sessions_clamps_selection() {
        let mut view = SessionListView::default();
        view.set_sessions(vec![summary("s1", None, false)]);
        view.move_selection(0);
        view.set_sessions(vec![]);
        assert!(view.selected_session().is_none());
    }

    #[test]
    fn overlay_wipes_content_painted_behind_it() {
        // Simulate a conversation frame already in the buffer: every cell of
        // row 3 holds text. One session renders border rows 0/5, one item at
        // row 1 and the border columns, so interior row 3 previously kept
        // the stale text.
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 6));
        for x in 0..20 {
            buf.cell_mut((x, 3)).unwrap().set_symbol("X");
        }
        let mut view = SessionListView::default();
        view.set_sessions(vec![summary("s1", None, false)]);
        view.render(Rect::new(0, 0, 20, 6), &mut buf);
        for x in 1..19 {
            assert_eq!(buf[(x as u16, 3)].symbol(), " ", "interior cell {x} leaked");
        }
    }
}
