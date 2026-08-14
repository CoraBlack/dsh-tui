//! Conversation view — renders the active session's fold state with
//! windowed scrolling (only the visible lines are laid out by Ratatui).
//!
//! Pure presentation: everything drawn comes from `SessionState`, which is
//! itself a pure fold of the durable event stream — what the user sees can be
//! reconstructed from the session log.

use std::collections::{HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, StatefulWidget,
    Widget, Wrap,
};

use dsh_client::{MessageView, SessionState, StreamingState, ToolCallView};

/// Accent color for the assistant role tag.
const ASSISTANT_TAG: &str = "●";
const USER_TAG: &str = "❯";
const TOOL_TAG: &str = "🔧";

/// One timeline block in render order: a message or a tool card.
#[derive(Debug, Clone)]
struct TimelineBlock {
    seq: u64,
    /// Set for collapsible blocks; the clickable summary line within `lines`.
    fold: Option<FoldTarget>,
    /// Index into `lines` of the foldable summary line (0 = first line).
    fold_line: usize,
    lines: Vec<Line<'static>>,
}

/// What a click on a collapsible summary line toggles.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FoldTarget {
    /// A tool call card (call id).
    Tool(String),
    /// An assistant message's reasoning block (message id).
    Reasoning(String),
    /// A subagent run's folded transcript (child session id).
    Subagent(String),
}

/// The conversation pane: renders `SessionState` into an area.
#[derive(Debug, Clone, Default)]
pub struct ConversationView {
    /// Lines from the bottom of the rendered text; 0 sticks to the latest.
    pub scroll_offset: usize,
    /// Tool call ids whose full card is expanded (Enter toggles).
    expanded_tools: HashSet<String>,
    /// Message ids whose reasoning is expanded (Tab toggles).
    expanded_reasoning: HashSet<String>,
    /// Child session ids whose subagent transcript is expanded.
    expanded_subagents: HashSet<String>,
    /// Screen rows (relative to the pane) of collapsible summary lines, for
    /// click-to-toggle. Rebuilt on every render.
    fold_rows: HashMap<u16, FoldTarget>,
    /// Cached render lines + total from the last build, keyed by a
    /// fingerprint of everything that affects them. Scroll-only redraws
    /// (the 30ms tick) reuse the cache instead of rebuilding the whole
    /// conversation (T8-7: >10k events must stay interactive).
    cache: Option<RenderCache>,
}

/// One cached render build: the fingerprint that produced it plus the
/// timeline blocks, per-block and per-line wrapped row counts, and the
/// wrapped total.
#[derive(Debug, Clone)]
struct RenderCache {
    fingerprint: u64,
    blocks: Vec<TimelineBlock>,
    /// Wrapped row count per block (parallel to `blocks`), so fold-row
    /// placement never re-measures text on cached redraws.
    block_rows: Vec<usize>,
    /// Flattened lines (blocks' lines in order) with their wrapped row
    /// counts, so windowing never re-measures text on cached redraws.
    lines: Vec<Line<'static>>,
    line_rows: Vec<usize>,
    total: usize,
}

/// A cheap fingerprint of everything that affects the COMMITTED timeline
/// build: session contents, the expanded sets, subagent runs, and the pane
/// width. The live streaming tail is rebuilt fresh every frame (chunks
/// arrive between ticks), so it never invalidates this cache; tool results
/// fold into an existing card without changing the map length, so each
/// card's completion markers are fingerprinted explicitly. Scroll-only
/// redraws keep the same fingerprint and reuse the cache.
fn render_fingerprint(
    view: &ConversationView,
    state: &SessionState,
    theme: &crate::theme::ThemeCtx,
    subagents: &[dsh_client::SubagentRun],
    child_states: &dsh_client::SessionStore,
    width: u16,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    state.messages.len().hash(&mut hasher);
    state.messages.iter().for_each(|m| m.seq.hash(&mut hasher));
    let mut tools: Vec<(u64, bool, bool)> = state
        .tool_calls
        .values()
        .map(|call| {
            (
                call.seq,
                call.result_text.is_some(),
                call.result_error.is_some(),
            )
        })
        .collect();
    tools.sort_unstable();
    tools.hash(&mut hasher);
    theme.mode.hash(&mut hasher);
    theme.no_color.hash(&mut hasher);
    subagents.len().hash(&mut hasher);
    for run in subagents {
        let child_len = child_states
            .get(&run.child_session_id)
            .map(|s| s.messages.len())
            .unwrap_or(0);
        child_len.hash(&mut hasher);
        // A streaming child transcript mutates without adding messages.
        let child_stream_len: Option<(usize, usize)> = child_states
            .get(&run.child_session_id)
            .and_then(|s| s.streaming.as_ref())
            .map(|s| (s.text.chars().count(), s.reasoning.chars().count()));
        child_stream_len.hash(&mut hasher);
    }
    width.hash(&mut hasher);
    // The expanded sets change which lines a block renders, so they are
    // part of the fingerprint.
    let mut expanded: Vec<&str> = view
        .expanded_tools
        .iter()
        .chain(view.expanded_reasoning.iter())
        .chain(view.expanded_subagents.iter())
        .map(String::as_str)
        .collect();
    expanded.sort_unstable();
    expanded.hash(&mut hasher);
    hasher.finish()
}

impl ConversationView {
    /// Builds the (unwrapped) timeline blocks for one session's COMMITTED
    /// fold state, honoring the expanded sets. Messages, completed tool
    /// cards, and the parent's subagent transcripts are interleaved by event
    /// seq. The live streaming tail is excluded: render() rebuilds it fresh
    /// every frame so chunk arrivals never invalidate the committed cache.
    fn committed_blocks(
        &self,
        state: &SessionState,
        theme: &crate::theme::ThemeCtx,
        subagents: &[dsh_client::SubagentRun],
        child_states: &dsh_client::SessionStore,
    ) -> Vec<TimelineBlock> {
        if state.messages.is_empty() && state.tool_calls.is_empty() {
            return Vec::new();
        }
        let mut timeline: Vec<TimelineBlock> = state
            .messages
            .iter()
            .map(|message| {
                let (lines, fold_line) = self.message_lines(message, theme);
                TimelineBlock {
                    seq: message.seq,
                    fold: if fold_line.is_some() {
                        Some(FoldTarget::Reasoning(message.id.clone()))
                    } else {
                        None
                    },
                    fold_line: fold_line.unwrap_or(0),
                    lines,
                }
            })
            .collect();
        timeline.extend(
            state
                .tool_calls
                .values()
                .filter(|call| call.result_text.is_some())
                .map(|call| TimelineBlock {
                    seq: call.seq,
                    fold: Some(FoldTarget::Tool(call.call_id.clone())),
                    fold_line: 0,
                    lines: tool_card_lines(
                        call,
                        self.expanded_tools.contains(&call.call_id),
                        theme,
                    ),
                }),
        );
        for run in subagents {
            let expanded = self.expanded_subagents.contains(&run.child_session_id);
            let lines = subagent_card_lines(
                run,
                child_states.get(&run.child_session_id),
                expanded,
                theme,
            );
            // Subagent transcripts have no parent event seq; anchor them just
            // after the last tool card by using a seq past every tool call.
            let seq = state
                .tool_calls
                .values()
                .map(|call| call.seq)
                .max()
                .unwrap_or(0)
                + 1;
            timeline.push(TimelineBlock {
                seq,
                fold: Some(FoldTarget::Subagent(run.child_session_id.clone())),
                fold_line: 0,
                lines,
            });
        }
        timeline.sort_by_key(|block| block.seq);
        timeline
    }

    pub fn new() -> Self {
        ConversationView::default()
    }

    /// Scrolls toward older content by `lines` lines.
    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_offset = self.scroll_offset.saturating_add(lines);
    }

    /// Scrolls toward the latest content by `lines` lines.
    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
    }

    /// Jumps to the latest content.
    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
    }

    /// Drops all cached rendering and view-local state: used when the
    /// conversation switches to a fresh session (the `n` command), so the
    /// pane cannot show stale content or folds from the previous session.
    pub fn reset(&mut self) {
        self.cache = None;
        self.scroll_offset = 0;
        self.expanded_tools.clear();
        self.expanded_reasoning.clear();
        self.expanded_subagents.clear();
        self.fold_rows.clear();
    }

    /// Toggles one tool call's card between summary and expanded.
    pub fn toggle_tool(&mut self, call_id: &str) {
        if !self.expanded_tools.remove(call_id) {
            self.expanded_tools.insert(call_id.to_string());
        }
    }

    /// Toggles one collapsible target (tool card, reasoning, subagent).
    pub fn toggle_fold(&mut self, target: &FoldTarget) {
        match target {
            FoldTarget::Tool(call_id) => self.toggle_tool(call_id),
            FoldTarget::Reasoning(message_id) => {
                if !self.expanded_reasoning.remove(message_id) {
                    self.expanded_reasoning.insert(message_id.clone());
                }
            }
            FoldTarget::Subagent(child_id) => {
                if !self.expanded_subagents.remove(child_id) {
                    self.expanded_subagents.insert(child_id.clone());
                }
            }
        }
    }

    /// The foldable target whose summary line is at `row` (pane-relative).
    pub fn fold_at(&self, row: u16) -> Option<FoldTarget> {
        self.fold_rows.get(&row).cloned()
    }

    /// Toggles the latest assistant message's reasoning between a one-line
    /// summary and the full text.
    pub fn toggle_reasoning(&mut self, state: &SessionState) {
        let Some(message) = state
            .messages
            .iter()
            .rev()
            .find(|m| m.role == "assistant" && !m.reasoning.is_empty())
        else {
            return;
        };
        if !self.expanded_reasoning.remove(&message.id) {
            self.expanded_reasoning.insert(message.id.clone());
        }
    }

    /// Renders the fold state, or a placeholder when no session exists yet;
    /// returns the total wrapped line count (the scrollbar maximum).
    pub fn render(
        &mut self,
        state: Option<&SessionState>,
        theme: &crate::theme::ThemeCtx,
        area: Rect,
        buf: &mut Buffer,
        subagents: &[dsh_client::SubagentRun],
        child_states: &dsh_client::SessionStore,
    ) -> usize {
        let Some(state) = state else {
            self.cache = None;
            let placeholder = Line::from(Span::styled(
                "no session — start typing and press Enter",
                Style::default().fg(theme.color(crate::theme::Role::Dim)),
            ));
            Paragraph::new(placeholder).render(area, buf);
            return 1;
        };
        // Nothing committed and no live stream: the hint line. A stream with
        // no committed content yet renders the fresh tail below instead.
        if state.messages.is_empty() && state.tool_calls.is_empty() && state.streaming.is_none() {
            self.cache = None;
            let placeholder = Line::from(Span::styled(
                "no conversation yet — type a prompt and press Enter",
                Style::default().fg(theme.color(crate::theme::Role::Dim)),
            ));
            Paragraph::new(placeholder).render(area, buf);
            return 1;
        }
        let fingerprint =
            render_fingerprint(self, state, theme, subagents, child_states, area.width);
        let use_cache = self
            .cache
            .as_ref()
            .map(|cache| cache.fingerprint == fingerprint)
            .unwrap_or(false);
        if !use_cache {
            let blocks = self.committed_blocks(state, theme, subagents, child_states);
            let block_rows: Vec<usize> = blocks
                .iter()
                .map(|block| wrapped_line_count(&block.lines, area.width))
                .collect();
            let lines: Vec<Line<'static>> = blocks
                .iter()
                .flat_map(|block| block.lines.iter().cloned())
                .collect();
            let line_rows: Vec<usize> = lines
                .iter()
                .map(|line| wrapped_line_count(std::slice::from_ref(line), area.width))
                .collect();
            let total: usize = line_rows.iter().sum();
            self.cache = Some(RenderCache {
                fingerprint,
                blocks,
                block_rows,
                lines,
                line_rows,
                total,
            });
        }
        let cache = self.cache.as_ref().expect("cache populated");
        // The live streaming tail is rebuilt fresh every frame from the
        // current chunk accumulation — chunks must never wait for a cache
        // invalidation to become visible.
        let tail_lines: Vec<Line<'static>> = state
            .streaming
            .as_ref()
            .map(|stream| streaming_lines(stream, theme))
            .unwrap_or_default();
        let tail_rows: Vec<usize> = tail_lines
            .iter()
            .map(|line| wrapped_line_count(std::slice::from_ref(line), area.width))
            .collect();
        let total = cache.total + tail_rows.iter().sum::<usize>();
        // The hit map depends on the rendered layout (scroll + area), so it
        // is rebuilt every frame, but from the cached per-block row counts.
        let scroll =
            (total.saturating_sub(area.height as usize)).saturating_sub(self.scroll_offset);
        self.fold_rows.clear();
        {
            let mut content_row = 0usize;
            for (block_index, block) in cache.blocks.iter().enumerate() {
                if let Some(fold) = &block.fold {
                    let summary = &block.lines[block.fold_line];
                    let summary_rows =
                        wrapped_line_count(std::slice::from_ref(summary), area.width);
                    for offset in 0..summary_rows {
                        let screen_row =
                            content_row as i64 + block.fold_line as i64 + offset as i64
                                - scroll as i64;
                        if (0..area.height as i64).contains(&screen_row) {
                            self.fold_rows.insert(screen_row as u16, fold.clone());
                        }
                    }
                }
                content_row += cache.block_rows[block_index];
            }
        }
        // Windowed rendering: only the wrapped rows in [scroll, scroll+height)
        // are laid out, so a 10k-event session costs O(visible) per redraw.
        let mut window_lines = Vec::with_capacity(
            (cache.lines.len() + tail_lines.len()).min(area.height as usize * 2),
        );
        let mut window_scroll = 0usize;
        let mut row_cursor = 0usize;
        let viewport_bottom = scroll + area.height as usize;
        let mut push_visible = |line: &Line<'static>, line_rows: usize| {
            let line_start = row_cursor;
            let line_end = row_cursor + line_rows;
            row_cursor = line_end;
            if line_end <= scroll || line_start >= viewport_bottom {
                return;
            }
            if window_lines.is_empty() {
                // The first visible line may start mid-wrap; the paragraph
                // scrolls within the window by the intra-line offset.
                window_scroll = scroll.saturating_sub(line_start);
            }
            window_lines.push(line.clone());
        };
        for (line, line_rows) in cache.lines.iter().zip(&cache.line_rows) {
            push_visible(line, *line_rows);
        }
        for (line, line_rows) in tail_lines.iter().zip(&tail_rows) {
            push_visible(line, *line_rows);
        }
        let paragraph = Paragraph::new(window_lines)
            .wrap(Wrap { trim: false })
            .scroll((window_scroll as u16, 0))
            .block(Block::default().borders(Borders::NONE));
        paragraph.render(area, buf);

        if total > area.height as usize {
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(Some("↑"))
                .end_symbol(Some("↓"));
            let mut scrollbar_state =
                ScrollbarState::new(total.saturating_sub(area.height as usize)).position(scroll);
            StatefulWidget::render(scrollbar, area, buf, &mut scrollbar_state);
        }

        total
    }

    /// Lines for one committed message: a role-tagged first line, dim
    /// reasoning (collapsed to one line unless Tab-expanded), then the text.
    /// Returns the lines plus the index of the reasoning summary line (the
    /// clickable fold target), when a collapsed reasoning block exists.
    fn message_lines(
        &self,
        message: &MessageView,
        theme: &crate::theme::ThemeCtx,
    ) -> (Vec<Line<'static>>, Option<usize>) {
        use crate::theme::Role;
        let mut lines = Vec::new();
        let mut fold_line = None;
        let (tag, role) = match message.role.as_str() {
            "user" => (USER_TAG, Role::User),
            "assistant" => (ASSISTANT_TAG, Role::Assistant),
            _ => (TOOL_TAG, Role::Tool),
        };
        lines.push(Line::from(Span::styled(
            format!("{tag} "),
            Style::default()
                .fg(theme.color(role))
                .add_modifier(Modifier::BOLD),
        )));
        if !message.reasoning.is_empty() {
            if self.expanded_reasoning.contains(&message.id) {
                for reasoning_line in message.reasoning.lines() {
                    lines.push(Line::from(Span::styled(
                        crate::sanitize::sanitize(reasoning_line),
                        Style::default().fg(theme.color(Role::Dim)),
                    )));
                }
            } else {
                let summary: String = crate::sanitize::sanitize(
                    message
                        .reasoning
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(80)
                        .collect::<String>()
                        .as_str(),
                );
                fold_line = Some(lines.len());
                lines.push(Line::from(Span::styled(
                    format!("   ⟳ {summary}  (click/Tab to expand)"),
                    Style::default().fg(theme.color(Role::Dim)),
                )));
            }
        }
        if message.role == "assistant" {
            // Assistant bodies get light markdown: fenced code blocks,
            // inline `code`, and **bold**.
            let base = Style::default();
            let code_style = Style::default().fg(theme.color(Role::Code));
            lines.extend(crate::markdown::render_body(
                &crate::sanitize::sanitize(&message.text),
                base,
                code_style,
            ));
        } else {
            for text_line in message.text.lines() {
                lines.push(Line::from(Span::raw(crate::sanitize::sanitize(text_line))));
            }
        }
        (lines, fold_line)
    }
}

/// Live streaming preview: dim reasoning above visible text.
fn streaming_lines(stream: &StreamingState, theme: &crate::theme::ThemeCtx) -> Vec<Line<'static>> {
    use crate::theme::Role;
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        "… ",
        Style::default()
            .fg(theme.color(Role::Assistant))
            .add_modifier(Modifier::BOLD),
    )));
    if !stream.reasoning.is_empty() {
        for reasoning_line in stream.reasoning.lines() {
            lines.push(Line::from(Span::styled(
                crate::sanitize::sanitize(reasoning_line),
                Style::default().fg(theme.color(Role::Dim)),
            )));
        }
    }
    for text_line in stream.text.lines() {
        lines.push(Line::from(Span::raw(crate::sanitize::sanitize(text_line))));
    }
    lines
}

/// Maximum expanded tool-result lines before an overflow note.
const TOOL_RESULT_MAX_LINES: usize = 25;

/// Tool card lines: a one-line summary (name + first result line) that
/// expands with Enter to show arguments and the result (capped).
fn tool_card_lines(
    call: &ToolCallView,
    expanded: bool,
    theme: &crate::theme::ThemeCtx,
) -> Vec<Line<'static>> {
    use crate::theme::Role;
    let result = call.result_text.as_deref().unwrap_or("");
    let summary_snippet: String = crate::sanitize::sanitize(
        result
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(80)
            .collect::<String>()
            .as_str(),
    );
    let args_snippet: String =
        crate::sanitize::sanitize(call.arguments.chars().take(60).collect::<String>().as_str());
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(
            "{TOOL_TAG} {} {} {}",
            crate::sanitize::sanitize(&call.name),
            if expanded { "▼" } else { "▶" },
            summary_snippet
        ),
        Style::default()
            .fg(theme.color(Role::Tool))
            .add_modifier(Modifier::BOLD),
    )));
    if expanded {
        if !args_snippet.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("   args: {args_snippet}"),
                Style::default().fg(theme.color(Role::Dim)),
            )));
        }
        let result_lines: Vec<&str> = result.lines().collect();
        let shown = result_lines.len().min(TOOL_RESULT_MAX_LINES);
        for result_line in &result_lines[..shown] {
            lines.push(Line::from(Span::styled(
                format!("   {}", crate::sanitize::sanitize(result_line)),
                Style::default().fg(theme.color(Role::Dim)),
            )));
        }
        if result_lines.len() > shown {
            lines.push(Line::from(Span::styled(
                format!("   … {} more lines", result_lines.len() - shown),
                Style::default().fg(theme.color(Role::Dim)),
            )));
        }
        lines.push(Line::from(Span::styled(
            "   Enter to collapse",
            Style::default().fg(theme.color(Role::Dim)),
        )));
    }
    lines
}

/// Subagent card lines: a one-line summary (child id + status + last
/// assistant text) that expands to show the child session's messages.
fn subagent_card_lines(
    run: &dsh_client::SubagentRun,
    child: Option<&SessionState>,
    expanded: bool,
    theme: &crate::theme::ThemeCtx,
) -> Vec<Line<'static>> {
    use crate::theme::Role;
    let short: String = run.child_session_id.chars().take(16).collect();
    let summary = child
        .and_then(|state| state.messages.iter().rev().find(|m| m.role == "assistant"))
        .map(|m| crate::sanitize::sanitize(&m.text))
        .unwrap_or_default();
    let summary_snippet: String = summary.chars().take(60).collect();
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(
            "🧩 subagent {} {} {} · {}",
            if expanded { "▼" } else { "▶" },
            short,
            run.status,
            summary_snippet
        ),
        Style::default()
            .fg(theme.color(Role::Tool))
            .add_modifier(Modifier::BOLD),
    )));
    if expanded {
        if let Some(child) = child {
            for message in &child.messages {
                let tag = match message.role.as_str() {
                    "user" => USER_TAG,
                    "assistant" => ASSISTANT_TAG,
                    _ => TOOL_TAG,
                };
                let text = crate::sanitize::sanitize(&message.text);
                for text_line in text.lines() {
                    lines.push(Line::from(Span::styled(
                        format!("   {tag} {text_line}"),
                        Style::default().fg(theme.color(Role::Dim)),
                    )));
                }
            }
        }
        lines.push(Line::from(Span::styled(
            "   click to collapse",
            Style::default().fg(theme.color(Role::Dim)),
        )));
    }
    lines
}

/// Computes the wrapped line count of `lines` at `width`, simulating
/// Ratatui's `WordWrapper` (break at spaces, hard-break overlong words) so the
/// scrollbar maximum tracks what `Paragraph` actually renders.
fn wrapped_line_count(lines: &[Line<'static>], width: u16) -> usize {
    use unicode_width::UnicodeWidthStr;
    let width = usize::from(width.max(1));
    lines
        .iter()
        .map(|line| {
            let text = line.to_string();
            let mut rows = 1usize;
            let mut used = 0usize;
            for (index, word) in text.split(' ').enumerate() {
                let word_width = word.width();
                // One consumed space column before every word but the first.
                let separator = if index == 0 { 0 } else { 1 };
                if used + separator + word_width <= width {
                    used += separator + word_width;
                } else {
                    rows += 1;
                    let mut remaining = word_width;
                    if remaining > width {
                        // A word wider than the viewport spills across rows.
                        rows += (remaining - 1) / width;
                        remaining %= width;
                    }
                    used = remaining;
                }
            }
            rows
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_client::SessionState;
    use dsh_wire::types::SessionEvent;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;

    fn apply(state: &mut SessionState, kind: &str, seq: u64, data: serde_json::Value) {
        let event: SessionEvent = serde_json::from_value(json!({
            "type": kind, "seq": seq, "time": seq, "data": data
        }))
        .unwrap();
        state.apply(&event);
    }

    fn full_turn(state: &mut SessionState) {
        apply(state, "turn/start", 0, json!({"turn": 1}));
        apply(
            state,
            "user/message",
            1,
            json!({
                "id": "u1", "role": "user",
                "content": [{"type": "text", "text": "ping"}],
                "source": {"kind": "user"}
            }),
        );
        apply(
            state,
            "assistant/message",
            2,
            json!({"turn": 1, "step": 1, "message": {
                "id": "a1", "role": "assistant",
                "content": [{"type": "text", "text": "hello world"}],
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        );
        apply(
            state,
            "turn/end",
            3,
            json!({"turn": 1, "reason": "success"}),
        );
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

    fn theme() -> crate::theme::ThemeCtx {
        crate::theme::ThemeCtx {
            mode: crate::theme::ThemeMode::Dark,
            no_color: false,
        }
    }

    fn render(state: Option<&SessionState>, width: u16, height: u16) -> Vec<String> {
        let store = dsh_client::SessionStore::new();
        render_with_store(state, width, height, &store)
    }

    fn render_with_store(
        state: Option<&SessionState>,
        width: u16,
        height: u16,
        store: &dsh_client::SessionStore,
    ) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        let theme = theme();
        terminal
            .draw(|frame| {
                view.render(state, &theme, frame.area(), frame.buffer_mut(), &[], store);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        buffer_lines(&buf)
    }

    fn render_total(state: Option<&SessionState>, width: u16, height: u16) -> usize {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        let theme = theme();
        let store = dsh_client::SessionStore::new();
        let mut total = 0;
        terminal
            .draw(|frame| {
                total = view.render(state, &theme, frame.area(), frame.buffer_mut(), &[], &store);
            })
            .unwrap();
        total
    }

    #[test]
    fn no_session_renders_placeholder() {
        let lines = render(None, 80, 24);
        let joined = lines.join("\n");
        assert!(
            joined.contains("no session"),
            "placeholder missing: {joined:?}"
        );
        assert_eq!(render_total(None, 80, 24), 1);
    }

    #[test]
    fn renders_user_and_assistant_messages() {
        let mut state = SessionState::new("s1".into());
        full_turn(&mut state);
        let lines = render(Some(&state), 80, 24);
        let joined = lines.join("\n");
        assert!(joined.contains("ping"), "user text missing: {joined:?}");
        assert!(
            joined.contains("hello world"),
            "assistant text missing: {joined:?}"
        );
        assert!(joined.contains(USER_TAG));
        assert!(joined.contains(ASSISTANT_TAG));
    }

    #[test]
    fn assistant_markdown_renders_code_blocks() {
        let mut state = SessionState::new("s1".into());
        apply(&mut state, "turn/start", 0, json!({"turn": 1}));
        apply(
            &mut state,
            "assistant/message",
            1,
            json!({"turn": 1, "step": 1, "message": {
                "id": "a1", "role": "assistant",
                "content": [{"type": "text", "text": "see:\n```rust\nfn main() {}\n```\nbye"}],
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        );
        let lines = render(Some(&state), 80, 24);
        let joined = lines.join("\n");
        assert!(
            joined.contains("```rust"),
            "lang marker missing: {joined:?}"
        );
        assert!(
            joined.contains("fn main() {}"),
            "code line missing: {joined:?}"
        );
    }

    #[test]
    fn empty_state_shows_hint() {
        let state = SessionState::new("s1".into());
        let lines = render(Some(&state), 80, 24);
        assert!(lines.join("\n").contains("no conversation yet"));
    }

    fn state_with_tool(state: &mut SessionState) {
        apply(state, "turn/start", 0, json!({"turn": 1}));
        apply(
            state,
            "tool/call",
            1,
            json!({"turn": 1, "step": 1, "callId": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}),
        );
        apply(
            state,
            "tool/result",
            2,
            json!({"turn": 1, "step": 1, "message": {
                "id": "tr1", "role": "tool",
                "content": [{"type": "tool-result", "toolCallId": "c1",
                    "content": [{"type": "text", "text": "file.txt"}]}],
                "source": {"kind": "tool", "toolName": "bash"}
            }}),
        );
        apply(
            state,
            "turn/end",
            3,
            json!({"turn": 1, "reason": "success"}),
        );
    }

    #[test]
    fn tool_card_interleaves_between_messages_by_seq() {
        // Timeline: user (seq 0) -> assistant (seq 2) -> tool/call (seq 3)
        // -> tool/result (seq 4) -> user2 (seq 5). The card must appear
        // after the assistant message and BEFORE user2, not at the end.
        let mut state = SessionState::new("s1".into());
        apply(
            &mut state,
            "user/message",
            0,
            json!({
                "id": "u1", "role": "user",
                "content": [{"type": "text", "text": "run it"}],
                "source": {"kind": "user"}
            }),
        );
        apply(
            &mut state,
            "assistant/message",
            2,
            json!({"turn": 1, "step": 1, "message": {
                "id": "a1", "role": "assistant",
                "content": [{"type": "text", "text": "calling bash"}],
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        );
        apply(
            &mut state,
            "tool/call",
            3,
            json!({"turn": 1, "step": 2, "callId": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}),
        );
        apply(
            &mut state,
            "tool/result",
            4,
            json!({"turn": 1, "step": 2, "message": {
                "id": "tr1", "role": "tool",
                "content": [{"type": "tool-result", "toolCallId": "c1",
                    "content": [{"type": "text", "text": "file.txt"}]}],
                "source": {"kind": "tool", "toolName": "bash"}
            }}),
        );
        apply(
            &mut state,
            "user/message",
            5,
            json!({
                "id": "u2", "role": "user",
                "content": [{"type": "text", "text": "and now this"}],
                "source": {"kind": "user"}
            }),
        );
        let rendered = render(Some(&state), 80, 24);
        let joined = rendered.join("\n");
        let assistant_pos = joined.find("calling bash").expect("assistant text");
        let card_pos = joined.find("file.txt").expect("tool card");
        let user2_pos = joined.find("and now this").expect("second user text");
        assert!(
            assistant_pos < card_pos && card_pos < user2_pos,
            "card must sit between assistant and the next user message: {joined:?}"
        );
    }

    #[test]
    fn fold_at_hits_summary_rows_and_respects_scroll() {
        // user(0) -> assistant(2) -> tool c1(3..4) -> user2(5); two cards to
        // force scrolling: c1 near the bottom, c2 further down.
        let mut state = SessionState::new("s1".into());
        apply(
            &mut state,
            "user/message",
            0,
            json!({
                "id": "u1", "role": "user",
                "content": [{"type": "text", "text": "run"}],
                "source": {"kind": "user"}
            }),
        );
        apply(
            &mut state,
            "assistant/message",
            1,
            json!({"turn": 1, "step": 1, "message": {
                "id": "a1", "role": "assistant",
                "content": [{"type": "text", "text": "two calls"}],
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        );
        for (call_id, seq_call, seq_result) in [("c1", 2u64, 3u64), ("c2", 4u64, 5u64)] {
            apply(
                &mut state,
                "tool/call",
                seq_call,
                json!({"turn": 1, "step": 1, "callId": call_id, "name": "bash", "arguments": "{}"}),
            );
            apply(
                &mut state,
                "tool/result",
                seq_result,
                json!({"turn": 1, "step": 1, "message": {
                    "id": format!("tr-{call_id}"), "role": "tool",
                    "content": [{"type": "tool-result", "toolCallId": call_id,
                        "content": [{"type": "text", "text": format!("out-{call_id}")}]}],
                    "source": {"kind": "tool", "toolName": "bash"}
                }}),
            );
        }

        let store = dsh_client::SessionStore::new();
        let backend = TestBackend::new(80, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        let theme = theme();
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        // Only c2's summary is visible (c1 scrolled above); its row must
        // resolve, and a row outside any card must not.
        let rendered = buffer_lines(&terminal.backend().buffer().clone()).join("\n");
        let c2_row = rendered
            .lines()
            .position(|line| line.contains("out-c2"))
            .expect("c2 summary visible") as u16;
        assert_eq!(view.fold_at(c2_row), Some(FoldTarget::Tool("c2".into())));
        assert_eq!(view.fold_at(0), None, "top rows are not cards");

        // Expanding c2 shifts its summary row down by one (the args line);
        // hit-testing tracks the new position.
        view.toggle_fold(&FoldTarget::Tool("c2".into()));
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        let rendered = buffer_lines(&terminal.backend().buffer().clone()).join("\n");
        let c2_row = rendered
            .lines()
            .position(|line| line.contains("out-c2"))
            .expect("c2 summary still visible") as u16;
        assert_eq!(view.fold_at(c2_row), Some(FoldTarget::Tool("c2".into())));
    }

    #[test]
    fn tool_card_summarizes_collapsed_and_expands() {
        let mut state = SessionState::new("s1".into());
        state_with_tool(&mut state);
        let collapsed = render(Some(&state), 80, 24).join("\n");
        assert!(collapsed.contains("bash"), "{collapsed:?}");
        assert!(
            collapsed.contains("file.txt"),
            "summary shows first result line"
        );
        assert!(!collapsed.contains("args:"), "collapsed hides arguments");

        // Expanding reveals the arguments + full result.
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        view.toggle_tool("c1");
        let theme = theme();
        let store = dsh_client::SessionStore::new();
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let expanded = buffer_lines(&buf).join("\n");
        assert!(expanded.contains("args:"), "{expanded:?}");
        assert!(expanded.contains("Enter to collapse"), "{expanded:?}");
    }

    #[test]
    fn toggle_tool_is_idempotent() {
        let mut view = ConversationView::new();
        view.toggle_tool("c1");
        view.toggle_tool("c1");
        // Rendering proves the collapsed state: no args line.
        let mut state = SessionState::new("s1".into());
        state_with_tool(&mut state);
        let lines = render(Some(&state), 80, 24).join("\n");
        assert!(!lines.contains("args:"));
    }

    #[test]
    fn reasoning_collapses_to_summary_and_expands_with_tab() {
        let mut state = SessionState::new("s1".into());
        apply(&mut state, "turn/start", 0, json!({"turn": 1}));
        apply(
            &mut state,
            "assistant/message",
            1,
            json!({"turn": 1, "step": 1, "message": {
                "id": "a1", "role": "assistant",
                "content": [
                    {"type": "reasoning", "text": "first reasoning line\nsecond line"},
                    {"type": "text", "text": "final answer"}
                ],
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        );
        let collapsed = render(Some(&state), 80, 24).join("\n");
        assert!(collapsed.contains("first reasoning line"), "{collapsed:?}");
        assert!(collapsed.contains("click/Tab to expand"), "{collapsed:?}");
        assert!(
            !collapsed.contains("second line"),
            "collapsed hides the rest"
        );

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        view.toggle_reasoning(&state);
        let theme = theme();
        let store = dsh_client::SessionStore::new();
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let expanded = buffer_lines(&buf).join("\n");
        assert!(expanded.contains("second line"), "{expanded:?}");
        assert!(!expanded.contains("click/Tab to expand"), "{expanded:?}");
    }

    #[test]
    fn reasoning_summary_is_clickable() {
        let mut state = SessionState::new("s1".into());
        apply(&mut state, "turn/start", 0, json!({"turn": 1}));
        apply(
            &mut state,
            "assistant/message",
            1,
            json!({"turn": 1, "step": 1, "message": {
                "id": "a1", "role": "assistant",
                "content": [
                    {"type": "reasoning", "text": "deep thinking"},
                    {"type": "text", "text": "final answer"}
                ],
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        );
        let store = dsh_client::SessionStore::new();
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        let theme = theme();
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        let rendered = buffer_lines(&terminal.backend().buffer().clone()).join("\n");
        let row = rendered
            .lines()
            .position(|line| line.contains("deep thinking"))
            .expect("reasoning summary visible") as u16;
        assert_eq!(view.fold_at(row), Some(FoldTarget::Reasoning("a1".into())));
        // Toggling through the fold target expands the reasoning.
        view.toggle_fold(&FoldTarget::Reasoning("a1".into()));
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        let rendered = buffer_lines(&terminal.backend().buffer().clone()).join("\n");
        assert!(
            rendered.contains("deep thinking"),
            "reasoning stays visible when expanded"
        );
    }

    #[test]
    fn ansi_and_control_chars_are_sanitized_at_the_render_boundary() {
        let mut state = SessionState::new("s1".into());
        apply(&mut state, "turn/start", 0, json!({"turn": 1}));
        apply(
            &mut state,
            "assistant/message",
            1,
            json!({"turn": 1, "step": 1, "message": {
                "id": "a1", "role": "assistant",
                "content": [{"type": "text", "text": "\x1b[31mred\x1b[0m \rplain"}],
                "source": {"kind": "model", "provider": "p", "model": "m"}
            }}),
        );
        let lines = render(Some(&state), 80, 24).join("\n");
        assert!(lines.contains("red plain"), "{lines:?}");
        assert!(
            !lines.contains('\u{1b}'),
            "escape must not reach the buffer"
        );
        assert!(
            !lines.contains('\r'),
            "carriage return must not reach the buffer"
        );
    }

    #[test]
    fn subagent_card_collapses_and_expands_the_child_transcript() {
        // Parent session with one message; a child session with a user +
        // assistant turn registered as a subagent run.
        let mut state = SessionState::new("parent".into());
        apply(
            &mut state,
            "user/message",
            0,
            json!({
                "id": "u1", "role": "user",
                "content": [{"type": "text", "text": "delegate"}],
                "source": {"kind": "user"}
            }),
        );
        let mut store = dsh_client::SessionStore::new();
        store.apply(&dsh_client::ClientEvent::SubagentStarted(
            dsh_wire::types::SubagentStartedNotification {
                parent_session_id: "parent".into(),
                child_session_id: "child".into(),
            },
        ));
        // Fold child messages into the child session state directly.
        let child_events = [
            serde_json::from_value(json!({
                "type": "user/message", "seq": 0, "time": 1,
                "data": {"id": "cu1", "role": "user",
                    "content": [{"type": "text", "text": "child prompt"}],
                    "source": {"kind": "user"}}
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "type": "assistant/message", "seq": 1, "time": 2,
                "data": {"turn": 1, "step": 1, "message": {
                    "id": "ca1", "role": "assistant",
                    "content": [{"type": "text", "text": "child answer"}],
                    "source": {"kind": "model", "provider": "p", "model": "m"}
                }}
            }))
            .unwrap(),
        ];
        store.restore("child", &child_events);
        let runs = store.children_of("parent").to_vec();

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        let theme = theme();
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &runs,
                    &store,
                );
            })
            .unwrap();
        let collapsed = buffer_lines(&terminal.backend().buffer().clone()).join("\n");
        assert!(collapsed.contains("subagent"), "{collapsed:?}");
        assert!(collapsed.contains("child"), "{collapsed:?}");
        assert!(
            !collapsed.contains("child prompt"),
            "collapsed hides the child transcript"
        );
        let row = collapsed
            .lines()
            .position(|line| line.contains("subagent"))
            .expect("subagent summary visible") as u16;
        assert_eq!(
            view.fold_at(row),
            Some(FoldTarget::Subagent("child".into()))
        );

        view.toggle_fold(&FoldTarget::Subagent("child".into()));
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &runs,
                    &store,
                );
            })
            .unwrap();
        let expanded = buffer_lines(&terminal.backend().buffer().clone()).join("\n");
        assert!(expanded.contains("child answer"), "{expanded:?}");
        assert!(expanded.contains("child prompt"), "{expanded:?}");
    }

    #[test]
    fn streaming_preview_is_rendered() {
        let mut state = SessionState::new("s1".into());
        apply(&mut state, "turn/start", 0, json!({"turn": 1}));
        apply(
            &mut state,
            "assistant/chunk",
            1,
            json!({"turn": 1, "step": 1, "chunk": {"type": "reasoning-delta", "index": 0, "text": "think"}}),
        );
        apply(
            &mut state,
            "assistant/chunk",
            2,
            json!({"turn": 1, "step": 1, "chunk": {"type": "text-delta", "index": 0, "text": "hel"}}),
        );
        let lines = render(Some(&state), 80, 24);
        let joined = lines.join("\n");
        assert!(joined.contains("hel"), "streaming text missing: {joined:?}");
        assert!(
            joined.contains("think"),
            "streaming reasoning missing: {joined:?}"
        );
    }

    /// Renders with ONE reused view instance (the fingerprint/cache path
    /// every live frame takes), unlike `render` which builds a fresh view.
    fn render_same_view(
        view: &mut ConversationView,
        state: Option<&SessionState>,
        width: u16,
        height: u16,
    ) -> Vec<String> {
        let store = dsh_client::SessionStore::new();
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = theme();
        terminal
            .draw(|frame| {
                view.render(state, &theme, frame.area(), frame.buffer_mut(), &[], &store);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        buffer_lines(&buf)
    }

    #[test]
    fn streaming_tail_updates_between_frames() {
        // The cached-render regression: chunks mutate the streaming tail,
        // and the tail must be rebuilt every frame even when the committed
        // fingerprint is unchanged — the T8-7 cache must not freeze the
        // preview on its first chunk.
        let mut state = SessionState::new("s1".into());
        apply(&mut state, "turn/start", 0, json!({"turn": 1}));
        apply(
            &mut state,
            "assistant/chunk",
            1,
            json!({"turn": 1, "step": 1, "chunk": {"type": "text-delta", "index": 0, "text": "hel"}}),
        );
        let mut view = ConversationView::new();
        let first = render_same_view(&mut view, Some(&state), 80, 24);
        let first_joined = first.join("\n");
        assert!(
            first_joined.contains("hel"),
            "first frame missing: {first_joined:?}"
        );
        apply(
            &mut state,
            "assistant/chunk",
            2,
            json!({"turn": 1, "step": 1, "chunk": {"type": "text-delta", "index": 0, "text": "lo"}}),
        );
        let second = render_same_view(&mut view, Some(&state), 80, 24);
        let joined = second.join("\n");
        assert!(
            joined.contains("hello"),
            "later chunk must appear on the next frame: {joined:?}"
        );
    }

    #[test]
    fn tool_result_appears_on_a_later_frame() {
        // Tool results fold into an existing card without adding a message;
        // the committed fingerprint must invalidate so the result text shows
        // immediately instead of at the next message event.
        let mut state = SessionState::new("s1".into());
        apply(&mut state, "turn/start", 0, json!({"turn": 1}));
        apply(
            &mut state,
            "tool/call",
            1,
            json!({"turn": 1, "step": 1, "callId": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}),
        );
        let mut view = ConversationView::new();
        let first = render_same_view(&mut view, Some(&state), 80, 24);
        assert!(
            !first.join("\n").contains("file.txt"),
            "result must not show before its event"
        );
        apply(
            &mut state,
            "tool/result",
            2,
            json!({"turn": 1, "step": 1, "message": {
                "id": "tr1", "role": "tool",
                "content": [{"type": "tool-result", "toolCallId": "c1",
                    "content": [{"type": "text", "text": "file.txt"}]}],
                "source": {"kind": "tool", "toolName": "bash"}
            }}),
        );
        let second = render_same_view(&mut view, Some(&state), 80, 24);
        let joined = second.join("\n");
        assert!(
            joined.contains("bash") && joined.contains("file.txt"),
            "completed card must appear after its result: {joined:?}"
        );
    }

    #[test]
    fn completed_tool_call_gets_a_summary_line() {
        let mut state = SessionState::new("s1".into());
        apply(
            &mut state,
            "tool/call",
            0,
            json!({"turn": 1, "step": 1, "callId": "c1", "name": "bash", "arguments": "{\"cmd\":\"ls\"}"}),
        );
        apply(
            &mut state,
            "tool/result",
            1,
            json!({"turn": 1, "step": 1, "message": {
                "id": "c1", "role": "user",
                "content": [{"type": "tool-result", "toolCallId": "c1", "content": [{"type": "text", "text": "src"}], "isError": false}],
                "source": {"kind": "tool", "callId": "c1"}
            }}),
        );
        let lines = render(Some(&state), 80, 24);
        let joined = lines.join("\n");
        assert!(joined.contains("bash"), "tool line missing: {joined:?}");
        assert!(joined.contains("src"), "tool result missing: {joined:?}");
    }

    #[test]
    fn windowed_scroll_shows_latest_by_default() {
        let mut state = SessionState::new("s1".into());
        // 40 user/assistant pairs well beyond a 24-line viewport.
        for turn in 0..40u64 {
            apply(
                &mut state,
                "turn/start",
                turn * 3,
                json!({"turn": turn + 1}),
            );
            apply(
                &mut state,
                "user/message",
                turn * 3 + 1,
                json!({
                    "id": format!("u{turn}"), "role": "user",
                    "content": [{"type": "text", "text": format!("prompt {turn}")}],
                    "source": {"kind": "user"}
                }),
            );
            apply(
                &mut state,
                "assistant/message",
                turn * 3 + 2,
                json!({"turn": turn + 1, "step": 1, "message": {
                    "id": format!("a{turn}"), "role": "assistant",
                    "content": [{"type": "text", "text": format!("answer {turn}")}],
                    "source": {"kind": "model", "provider": "p", "model": "m"}
                }}),
            );
        }
        let lines = render(Some(&state), 80, 24);
        let joined = lines.join("\n");
        // The default sticks to the latest: the last answer is visible and the
        // first prompt is scrolled out.
        assert!(
            joined.contains("answer 39"),
            "latest content missing: {joined:?}"
        );
        assert!(
            !joined.contains("prompt 0"),
            "oldest content should be scrolled out"
        );
    }

    #[test]
    fn line_count_matches_wrapped_content() {
        let mut state = SessionState::new("s1".into());
        full_turn(&mut state);
        // A narrow viewport forces wrapping; the reported total must exceed
        // the unwrapped line count.
        let total = render_total(Some(&state), 20, 10);
        assert!(total >= 4, "expected at least 4 wrapped lines, got {total}");
    }

    /// Builds a session with `pairs` user/assistant turns (each assistant
    /// message carries reasoning + text), mimicking a long-lived session.
    fn long_session(pairs: usize) -> SessionState {
        let mut state = SessionState::new("s1".into());
        let mut seq = 0u64;
        for turn in 0..pairs as u64 {
            apply(
                &mut state,
                "user/message",
                seq,
                json!({
                    "id": format!("u{turn}"), "role": "user",
                    "content": [{"type": "text", "text": format!("prompt {turn}")}],
                    "source": {"kind": "user"}
                }),
            );
            seq += 1;
            apply(
                &mut state,
                "assistant/message",
                seq,
                json!({"turn": turn + 1, "step": 1, "message": {
                    "id": format!("a{turn}"), "role": "assistant",
                    "content": [
                        {"type": "reasoning", "text": format!("thinking {turn}\nmore {turn}")},
                        {"type": "text", "text": format!("answer {turn}")}
                    ],
                    "source": {"kind": "model", "provider": "p", "model": "m"}
                }}),
            );
            seq += 1;
            apply(
                &mut state,
                "turn/end",
                seq,
                json!({"turn": turn + 1, "reason": {"kind": "completed"}}),
            );
            seq += 1;
        }
        state
    }

    #[test]
    fn ten_thousand_events_render_within_budget() {
        // T8-7 benchmark record: a 10k-event session (2500 turns x 4 events)
        // must build its render lines quickly enough to stay interactive at
        // 30fps (33ms/frame). The first draw pays the full build; every
        // scroll-only redraw (the 30ms tick) reuses the cached timeline.
        let state = long_session(2500);
        let store = dsh_client::SessionStore::new();
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut view = ConversationView::new();
        let theme = theme();

        let started = std::time::Instant::now();
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        let build_elapsed = started.elapsed();
        eprintln!("10k-event full build took {build_elapsed:?}");
        assert!(
            build_elapsed < std::time::Duration::from_millis(250),
            "10k-event build must stay under 250ms, took {build_elapsed:?}"
        );

        // Scroll-only redraws reuse the cache and must be far cheaper.
        view.scroll_up(5);
        let started = std::time::Instant::now();
        terminal
            .draw(|frame| {
                view.render(
                    Some(&state),
                    &theme,
                    frame.area(),
                    frame.buffer_mut(),
                    &[],
                    &store,
                );
            })
            .unwrap();
        let redraw_elapsed = started.elapsed();
        eprintln!("10k-event cached redraw took {redraw_elapsed:?}");
        assert!(
            redraw_elapsed < std::time::Duration::from_millis(20),
            "cached redraw must stay under 20ms, took {redraw_elapsed:?}"
        );
    }
}
