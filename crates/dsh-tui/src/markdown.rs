//! Light markdown rendering for assistant message bodies.
//!
//! Fenced ``` code blocks render as an indented block with the language tag
//! and a truncation cap; inline `` `code` `` and **bold** spans get distinct
//! styles. Everything else passes through as plain text. The functions are
//! pure over text + styles — the caller sanitizes input beforehand.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// Maximum rendered code-block lines before a truncation note.
pub const CODE_BLOCK_MAX_LINES: usize = 30;

/// Renders one message body into styled lines. Unclosed fences swallow the
/// rest of the text into the code block (partial streaming input is not
/// markdown-rendered, so this only matters for committed messages).
pub fn render_body(text: &str, base: Style, code: Style) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        let Some(fence) = rest.find("```") else {
            for line in rest.lines() {
                out.push(Line::from(inline_spans(line, base, code)));
            }
            return out;
        };
        // `.lines()` drops the newline before the fence and keeps interior
        // blank lines.
        for line in rest[..fence].lines() {
            out.push(Line::from(inline_spans(line, base, code)));
        }
        let after_open = &rest[fence + 3..];
        // The opening fence may carry a language tag on the same line; the
        // remainder of that line is dropped.
        let (lang, after_lang) = match after_open.find('\n') {
            Some(idx) => (after_open[..idx].trim(), &after_open[idx + 1..]),
            None => ("", ""),
        };
        let close = after_lang.find("```").unwrap_or(after_lang.len());
        push_code_block(&mut out, lang, &after_lang[..close], code);
        if close == after_lang.len() {
            // Unterminated fence: everything left is code.
            return out;
        }
        // Drop the closing fence's line terminator so the next paragraph
        // does not start with a blank line.
        rest = &after_lang[close + 3..];
        if let Some(stripped) = rest.strip_prefix('\n') {
            rest = stripped;
        }
    }
}

/// Appends one fenced code block: a dim language marker, the indented code
/// lines, and a truncation note when the cap is exceeded.
fn push_code_block(out: &mut Vec<Line<'static>>, lang: &str, code: &str, code_style: Style) {
    if !lang.is_empty() {
        out.push(Line::from(Span::styled(
            format!("   ```{lang}"),
            code_style.add_modifier(Modifier::DIM),
        )));
    }
    let lines: Vec<&str> = code.lines().collect();
    let shown = lines.len().min(CODE_BLOCK_MAX_LINES);
    for line in &lines[..shown] {
        out.push(Line::from(Span::styled(format!("   {line}"), code_style)));
    }
    if lines.len() > shown {
        out.push(Line::from(Span::styled(
            "   … (truncated)",
            code_style.add_modifier(Modifier::DIM),
        )));
    }
}

/// Splits one line into spans: inline `` `code` `` gets `code_style` and
/// **bold** segments get the BOLD modifier; unclosed markers render raw.
fn inline_spans(line: &str, base: Style, code: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = line;
    loop {
        let tick = rest.find('`');
        let bold = rest.find("**");
        match (tick, bold) {
            (None, None) => {
                if !rest.is_empty() {
                    spans.push(Span::styled(rest.to_string(), base));
                }
                return spans;
            }
            (Some(t), Some(b)) if b < t => push_bold(&mut spans, &mut rest, base, b),
            (Some(t), _) => push_inline_code(&mut spans, &mut rest, base, code, t),
            (None, Some(b)) => push_bold(&mut spans, &mut rest, base, b),
        }
    }
}

fn push_inline_code(
    spans: &mut Vec<Span<'static>>,
    rest: &mut &str,
    base: Style,
    code: Style,
    tick: usize,
) {
    if tick > 0 {
        spans.push(Span::styled(rest[..tick].to_string(), base));
    }
    let after = &rest[tick + 1..];
    match after.find('`') {
        Some(close) => {
            spans.push(Span::styled(after[..close].to_string(), code));
            *rest = &after[close + 1..];
        }
        None => {
            spans.push(Span::raw("`"));
            *rest = after;
        }
    }
}

fn push_bold(spans: &mut Vec<Span<'static>>, rest: &mut &str, base: Style, bold: usize) {
    if bold > 0 {
        spans.push(Span::styled(rest[..bold].to_string(), base));
    }
    let after = &rest[bold + 2..];
    match after.find("**") {
        Some(close) => {
            spans.push(Span::styled(
                after[..close].to_string(),
                base.add_modifier(Modifier::BOLD),
            ));
            *rest = &after[close + 2..];
        }
        None => {
            spans.push(Span::raw("**"));
            *rest = after;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    fn styles() -> (Style, Style) {
        (
            Style::default().fg(Color::White),
            Style::default().fg(Color::Cyan),
        )
    }

    fn texts(lines: Vec<Line<'static>>) -> Vec<String> {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn plain_text_passes_through() {
        let (base, code) = styles();
        assert_eq!(
            texts(render_body("hello\nworld", base, code)),
            vec!["hello", "world"]
        );
        assert_eq!(texts(render_body("", base, code)), Vec::<String>::new());
    }

    #[test]
    fn fenced_blocks_render_indented_with_lang_marker() {
        let (base, code) = styles();
        let text = "before\n```rust\nfn main() {}\n```\nafter";
        let rendered = texts(render_body(text, base, code));
        assert_eq!(
            rendered,
            vec!["before", "   ```rust", "   fn main() {}", "after"]
        );
    }

    #[test]
    fn unterminated_fence_swallows_the_rest() {
        let (base, code) = styles();
        let rendered = texts(render_body("text\n```\nstill code", base, code));
        assert_eq!(rendered, vec!["text", "   still code"]);
    }

    #[test]
    fn code_blocks_are_capped_with_a_note() {
        let (base, code) = styles();
        let body = format!("```\n{}\n```", "x\n".repeat(CODE_BLOCK_MAX_LINES + 5));
        let rendered = texts(render_body(&body, base, code));
        assert_eq!(rendered.len(), CODE_BLOCK_MAX_LINES + 1);
        assert_eq!(rendered.last().unwrap(), "   … (truncated)");
    }

    #[test]
    fn inline_code_and_bold_are_spanned() {
        let (base, code) = styles();
        let spans = inline_spans("use `cargo test` and **ship it** now", base, code);
        // The delimiters are consumed by the parser; only the content stays.
        let joined: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(joined, "use cargo test and ship it now");
        assert!(
            spans.iter().any(|s| s.style.fg == Some(Color::Cyan)),
            "inline code must carry the code style"
        );
        assert!(
            spans.iter().any(|s| s.style.add_modifier == Modifier::BOLD),
            "bold segment must carry the bold modifier"
        );
    }

    #[test]
    fn unclosed_inline_markers_render_raw() {
        let (base, code) = styles();
        assert_eq!(
            texts(vec![Line::from(inline_spans("a `b", base, code))]),
            vec!["a `b"]
        );
        assert_eq!(
            texts(vec![Line::from(inline_spans("a **b", base, code))]),
            vec!["a **b"]
        );
    }
}
