//! Session list view — the Ctrl+R overlay listing persisted + live sessions
//! with folded titles; j/k navigate, Enter restores, n starts fresh.

use dsh_client::SessionSummary;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, StatefulWidget, Widget};
use unicode_width::UnicodeWidthStr;

/// The session list overlay model: the entries plus the cursor.
#[derive(Debug, Default)]
pub struct SessionListView {
    pub sessions: Vec<SessionSummary>,
    pub selected: usize,
}

impl SessionListView {
    /// Replaces the entries; live sessions float to the top, then
    /// newest-first, so the visible order is stable.
    pub fn set_sessions(&mut self, mut sessions: Vec<SessionSummary>) {
        sessions.sort_by(|a, b| b.live.cmp(&a.live).then(b.created_at.cmp(&a.created_at)));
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
        let inner_width = area.width.saturating_sub(2) as usize;
        let items: Vec<ListItem> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(index, session)| session_item(index, session, inner_width))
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

/// One list row: index, width-truncated title, short id, relative age, and
/// the liveness tag. The title shrinks to fit the remaining inner width so
/// long titles never wrap the row.
fn session_item(index: usize, session: &SessionSummary, inner_width: usize) -> ListItem<'static> {
    let title = crate::sanitize::sanitize(session.title.as_deref().unwrap_or("(no title)"));
    let short: String = session.id.chars().take(16).collect();
    let tag = if session.live {
        " live"
    } else if session.persisted {
        " persisted"
    } else {
        ""
    };
    let prefix = format!(" {index} ");
    let suffix = format!("  {short}  {}", relative_time(session.created_at, now_ms()));
    let prefix_width = UnicodeWidthStr::width(prefix.as_str());
    let suffix_width = UnicodeWidthStr::width(suffix.as_str()) + UnicodeWidthStr::width(tag);
    let title = truncate_width(
        &title,
        inner_width
            .saturating_sub(prefix_width + suffix_width + 1)
            .max(1),
    );
    let line = Line::from(vec![
        Span::styled(prefix, Style::default().fg(Color::DarkGray)),
        Span::styled(
            title,
            Style::default().fg(if session.live {
                Color::Green
            } else {
                Color::White
            }),
        ),
        Span::styled(suffix, Style::default().fg(Color::DarkGray)),
        Span::styled(tag, Style::default().fg(Color::Cyan)),
    ]);
    ListItem::new(line)
}

/// Milliseconds since the UNIX epoch, for the relative-age column.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Compact relative age: `now`, `5m`, `3h`, `2d`, then the date.
fn relative_time(created_at: u64, now: u64) -> String {
    let age = now.saturating_sub(created_at);
    const MINUTE: u64 = 60_000;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const WEEK: u64 = 7 * DAY;
    if age < MINUTE {
        "now".to_string()
    } else if age < HOUR {
        format!("{}m", age / MINUTE)
    } else if age < DAY {
        format!("{}h", age / HOUR)
    } else if age < WEEK {
        format!("{}d", age / DAY)
    } else {
        let days = created_at / DAY;
        let (y, m, d) = civil_from_days(days);
        format!("{y:04}-{m:02}-{d:02}")
    }
}

/// Days-since-epoch to civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as u64, m, d)
}

/// Truncates `text` (by display width) to at most `max` columns, appending
/// an ellipsis when cut.
fn truncate_width(text: &str, max: usize) -> String {
    if UnicodeWidthStr::width(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut width = 0usize;
    for ch in text.chars() {
        let w = UnicodeWidthStr::width(ch.to_string().as_str());
        if width + w + 1 > max {
            break;
        }
        out.push(ch);
        width += w;
    }
    out.push('…');
    out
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

    #[test]
    fn live_sessions_sort_to_the_top_then_newest_first() {
        let mut view = SessionListView::default();
        let mut old_live = summary("s-old-live", None, true);
        old_live.created_at = 1_000;
        let mut new_idle = summary("s-new-idle", None, false);
        new_idle.created_at = 9_000;
        let mut old_idle = summary("s-old-idle", None, false);
        old_idle.created_at = 1_000;
        let mut new_live = summary("s-new-live", None, true);
        new_live.created_at = 8_000;
        view.set_sessions(vec![old_live, new_idle, old_idle, new_live]);
        let ids: Vec<&str> = view.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["s-new-live", "s-old-live", "s-new-idle", "s-old-idle"],
            "live first, then newest-first"
        );
    }

    #[test]
    fn relative_time_formats_compact_ages_and_dates() {
        let now = 1_700_000_000_000u64;
        assert_eq!(relative_time(now - 5_000, now), "now");
        assert_eq!(relative_time(now - 5 * 60_000, now), "5m");
        assert_eq!(relative_time(now - 3 * 3_600_000, now), "3h");
        assert_eq!(relative_time(now - 2 * 86_400_000, now), "2d");
        assert_eq!(relative_time(now - 30 * 86_400_000, now), "2023-10-15");
        assert_eq!(relative_time(now + 10_000, now), "now", "future clamps");
    }

    #[test]
    fn truncate_width_cuts_long_titles_with_ellipsis() {
        assert_eq!(truncate_width("short", 20), "short");
        assert_eq!(truncate_width("hello world", 9), "hello wo…");
        assert_eq!(
            truncate_width("你好世界", 3),
            "你…",
            "wide chars count as 2 columns"
        );
        assert_eq!(truncate_width("x", 1), "x", "fits exactly, no truncation");
        assert_eq!(
            truncate_width("xy", 1),
            "…",
            "nothing but the ellipsis fits"
        );
    }

    #[test]
    fn long_titles_are_truncated_to_the_row_width() {
        let mut view = SessionListView::default();
        view.set_sessions(vec![summary(
            "s1",
            Some("a very long title that cannot possibly fit"),
            false,
        )]);
        let text = render(&mut view, 40, 6);
        assert!(
            !text.contains("cannot possibly fit"),
            "the full title must not wrap onto later rows: {text:?}"
        );
        assert!(text.contains('…'), "truncation must be marked: {text:?}");
    }
}
