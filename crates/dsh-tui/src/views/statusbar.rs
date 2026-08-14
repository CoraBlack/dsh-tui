//! Status bar — one line summarizing connection, active session, approval
//! policy, and transient messages.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::app::{App, AppState};

/// The one-line status bar under the conversation and input panes.
#[derive(Debug, Default)]
pub struct StatusBar;

impl StatusBar {
    pub fn render(&self, app: &App, area: Rect, buf: &mut Buffer) {
        let spans = status_spans(app);
        Paragraph::new(Line::from(spans)).render(area, buf);
    }
}

fn status_spans(app: &App) -> Vec<Span<'static>> {
    use crate::theme::Role;
    let theme = crate::theme::ThemeCtx {
        mode: app.theme_mode,
        no_color: app.no_color,
    };
    let mut spans = Vec::new();
    spans.push(Span::styled(
        format!(" {} ", state_label(app.state)),
        Style::default().fg(if app.state == AppState::Running {
            theme.color(Role::Ok)
        } else {
            theme.color(Role::Dim)
        }),
    ));
    match &app.active_session {
        Some(id) => {
            let short: String = id.chars().take(12).collect();
            spans.push(Span::styled(
                format!(" session {short} "),
                Style::default().fg(theme.color(Role::User)),
            ));
            if let Some(state) = app.active_state() {
                if let Some(policy) = &state.approval_policy {
                    spans.push(Span::styled(
                        format!(" policy:{policy} "),
                        Style::default().fg(theme.color(Role::Selected)),
                    ));
                }
                if let Some(error) = &state.protocol_error {
                    spans.push(Span::styled(
                        format!(" ⚠ {} ", truncate(error, 40)),
                        Style::default()
                            .fg(theme.color(Role::Warning))
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                if !state.reconstruction_ok() {
                    spans.push(Span::styled(
                        " ⚠ log incomplete ",
                        Style::default()
                            .fg(theme.color(Role::Warning))
                            .add_modifier(Modifier::BOLD),
                    ));
                }
            }
        }
        None => {
            spans.push(Span::styled(
                " no session ",
                Style::default().fg(theme.color(Role::Dim)),
            ));
        }
    }
    if let Some(message) = &app.message {
        spans.push(Span::styled(
            format!(" {} ", crate::sanitize::sanitize(&truncate(message, 40))),
            Style::default().fg(theme.color(Role::Selected)),
        ));
    }
    spans.push(Span::styled(
        " ^U/^D scroll · ^C cancel/quit",
        Style::default().fg(theme.color(Role::Dim)),
    ));
    spans
}

fn state_label(state: AppState) -> &'static str {
    match state {
        AppState::Booting => "connecting",
        AppState::Ready => "ready",
        AppState::Running => "running",
        AppState::Quitting => "quitting",
    }
}

/// Truncates `text` to at most `max` characters (unicode-safe), appending an
/// ellipsis when it was cut — the status bar is one line and must never
/// overflow into the neighboring panes.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_client::ClientEvent;
    use dsh_wire::types::{SessionEventNotification, SessionStatusNotification};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;

    fn event_notification(kind: &str, seq: u64) -> ClientEvent {
        let data = if kind == "approval/policy" {
            json!({"policy": "ask"})
        } else {
            json!({"turn": 1, "reason": "success"})
        };
        ClientEvent::SessionEvent(SessionEventNotification {
            session_id: "s1".into(),
            event: serde_json::from_value(json!({
                "type": kind, "seq": seq, "time": seq, "data": data
            }))
            .unwrap(),
        })
    }

    fn status(status: dsh_wire::SessionStatus) -> ClientEvent {
        ClientEvent::SessionStatus(SessionStatusNotification {
            session_id: "s1".into(),
            status,
        })
    }

    fn bar_text(app: &App, width: u16) -> String {
        let backend = TestBackend::new(width, 1);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                StatusBar.render(app, frame.area(), frame.buffer_mut());
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.width as usize)
            .map(|col| buf[(col as u16, 0)].symbol())
            .collect()
    }

    #[test]
    fn booting_state_shows_connecting() {
        let app = App::new();
        assert!(bar_text(&app, 80).contains("connecting"));
        assert!(bar_text(&app, 80).contains("no session"));
    }

    #[test]
    fn ready_with_session_shows_id_and_policy() {
        let mut app = App::new();
        app.apply_client_event(event_notification("approval/policy", 0));
        let text = bar_text(&app, 120);
        assert!(text.contains("ready"));
        assert!(text.contains("session s1"));
        assert!(text.contains("policy:"));
    }

    #[test]
    fn running_state_highlights_and_message_is_shown() {
        let mut app = App::new();
        app.apply_client_event(event_notification("turn/start", 0));
        app.apply_client_event(status(dsh_wire::SessionStatus::Running));
        app.message = Some("test message".into());
        let text = bar_text(&app, 120);
        assert!(text.contains("running"));
        assert!(text.contains("test message"));
    }

    #[test]
    fn protocol_error_is_flagged() {
        let mut app = App::new();
        app.apply_client_event(event_notification("assistant/message", 0)); // malformed payload
        let text = bar_text(&app, 160);
        assert!(text.contains("⚠"));
        assert!(text.contains("malformed"));
    }

    #[test]
    fn key_hints_are_present() {
        let app = App::new();
        assert!(bar_text(&app, 80).contains("^C cancel/quit"));
    }

    #[test]
    fn long_messages_and_errors_are_truncated() {
        let mut app = App::new();
        app.apply_client_event(event_notification("turn/start", 0));
        app.message = Some("x".repeat(200));
        let text = bar_text(&app, 80);
        assert!(
            text.contains('…'),
            "long message must be truncated with an ellipsis: {text:?}"
        );
        assert!(
            text.len() < 160,
            "truncated bar must stay bounded: {} chars",
            text.len()
        );
    }

    #[test]
    fn truncate_keeps_short_text_and_cuts_long_unicode() {
        assert_eq!(truncate("short", 40), "short");
        let long = "你好".repeat(100);
        let cut = truncate(&long, 10);
        assert!(cut.ends_with('…'));
        assert!(cut.chars().count() <= 10);
    }
}
