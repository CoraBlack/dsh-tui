//! Approval panel — renders pending bridge approval requests and the
//! y/n answer hint.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};

use dsh_client::TuiApprovalRequestView;

/// The pending-approval banner shown above the input area.
#[derive(Debug, Default)]
pub struct ApprovalPanel;

impl ApprovalPanel {
    /// Renders every pending request; the user answers the first with y/n.
    pub fn render(&self, approvals: &[TuiApprovalRequestView], area: Rect, buf: &mut Buffer) {
        let mut lines = Vec::new();
        for (index, approval) in approvals.iter().enumerate() {
            let tag = if index == 0 { "▶" } else { " " };
            let mut spans = vec![
                Span::styled(
                    format!(" {tag} "),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        "approve {}? ",
                        crate::sanitize::sanitize(&approval.tool_name)
                    ),
                    Style::default().fg(Color::Yellow),
                ),
            ];
            if let Some(reason) = &approval.reason {
                spans.push(Span::styled(
                    crate::sanitize::sanitize(reason),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            lines.push(Line::from(spans));
        }
        if lines.is_empty() {
            return;
        }
        lines.push(Line::from(Span::styled(
            " y allow · n reject · Esc ignore",
            Style::default().fg(Color::DarkGray),
        )));
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" approval "))
            .render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_client::TuiApprovalRequestView;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn request(tool: &str, reason: Option<&str>) -> TuiApprovalRequestView {
        TuiApprovalRequestView {
            interaction_id: "tui-1".into(),
            tool_name: tool.into(),
            call_id: None,
            reason: reason.map(str::to_string),
        }
    }

    fn render(approvals: &[TuiApprovalRequestView], width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                ApprovalPanel.render(approvals, frame.area(), frame.buffer_mut());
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
        let text = render(&[], 60, 4);
        assert!(
            text.trim().is_empty(),
            "empty panel must be blank: {text:?}"
        );
    }

    #[test]
    fn renders_tool_reason_and_hint() {
        let text = render(&[request("bash", Some("escalate sandbox"))], 80, 4);
        assert!(text.contains("approve bash"), "{text:?}");
        assert!(text.contains("escalate sandbox"), "{text:?}");
        assert!(text.contains("y allow"), "{text:?}");
        assert!(text.contains("n reject"), "{text:?}");
    }

    #[test]
    fn first_request_is_marked_and_multiple_are_listed() {
        let text = render(&[request("bash", None), request("fs", None)], 80, 5);
        assert!(text.contains('▶'), "{text:?}");
        assert!(text.contains("approve bash"), "{text:?}");
        assert!(text.contains("approve fs"), "{text:?}");
    }
}
