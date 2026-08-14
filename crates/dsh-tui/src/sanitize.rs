//! Text sanitizing at the render boundary.
//!
//! Model/tool output is untrusted terminal input: ANSI escape sequences,
//! control characters, and invisible/directional Unicode controls would be
//! interpreted by the terminal (color/cursor changes, line overwrites,
//! display reordering) and corrupt the TUI layout — or hide content.
//! Every text that enters a `Span` passes through [`sanitize`] first.

/// Strips ANSI escape sequences, control characters, zero-width/directional
/// Unicode controls, and replacement characters from one text run, keeping
/// ordinary whitespace (including `\t` and `\n`) intact so multi-line
/// content still wraps correctly. `\r` is dropped: Windows tool output
/// commonly carries `\r\n`, and a lone `\r` would otherwise overwrite the
/// rendered line. The directional set mirrors the harness title cleaner
/// (`dsh-session-title/src/normalize.ts`), which strips these as
/// "directional and invisible controls that can make a displayed title
/// deceptive" — tool output is untrusted input, and bidi overrides can
/// reorder what the user sees. ZWNJ/ZWJ (`\u{200c}`/`\u{200d}`) are kept so
/// emoji sequences still compose.
pub fn sanitize(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        match ch {
            // ESC (CSI: ESC [ ... final byte; OSC: ESC ] ... BEL or ESC \).
            '\u{1b}' => {
                let Some(next) = chars.get(i + 1).copied() else {
                    break;
                };
                match next {
                    '[' => {
                        // CSI: consume parameters (0x30-0x3F), intermediates
                        // (0x20-0x2F), then one final byte (0x40-0x7E).
                        i += 2;
                        while i < chars.len() {
                            let c = chars[i];
                            i += 1;
                            if ('\u{40}'..='\u{7e}').contains(&c) {
                                break;
                            }
                        }
                    }
                    ']' => {
                        // OSC: consume until BEL or ESC \.
                        i += 2;
                        while i < chars.len() {
                            let c = chars[i];
                            i += 1;
                            if c == '\u{07}' {
                                break;
                            }
                            if c == '\u{1b}' && chars.get(i) == Some(&'\\') {
                                i += 1;
                                break;
                            }
                        }
                    }
                    // Lone ESC before an ordinary char: drop the ESC itself
                    // and keep scanning from the next char.
                    _ => i += 1,
                }
            }
            // C0 control characters, minus the whitespace we keep.
            '\u{00}'..='\u{08}' | '\u{0b}' | '\u{0c}' | '\u{0e}'..='\u{1f}' | '\u{7f}' => {
                i += 1;
            }
            // C1 controls.
            '\u{80}'..='\u{9f}' => {
                i += 1;
            }
            // Carriage return: drop (Windows line endings still split on \n).
            '\r' => {
                i += 1;
            }
            // Zero-width space, LRM/RLM, bidi overrides/isolates, word
            // joiners, and BOM — invisible or display-reordering controls
            // (the harness title cleaner's directional set).
            '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}' => {
                i += 1;
            }
            // U+FFFD: the replacement character — a lossy-decode residue,
            // never real content.
            '\u{fffd}' => {
                i += 1;
            }
            _ => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_csi_color_sequences() {
        assert_eq!(sanitize("a\x1b[31mred\x1b[0m b"), "ared b");
    }

    #[test]
    fn strips_osc_sequences_terminated_by_bel_or_esc() {
        assert_eq!(sanitize("x\x1b]0;title\x07y"), "xy");
        assert_eq!(sanitize("x\x1b]8;;http://e\x1b\\y"), "xy");
    }

    #[test]
    fn strips_lone_esc_and_control_chars_but_keeps_whitespace() {
        assert_eq!(sanitize("a\x1bb"), "ab");
        assert_eq!(sanitize("a\x00b\x07c"), "abc");
        assert_eq!(sanitize("a\tb\nc"), "a\tb\nc");
    }

    #[test]
    fn drops_carriage_returns() {
        assert_eq!(sanitize("one\r\ntwo"), "one\ntwo");
        assert_eq!(sanitize("over\rwrite"), "overwrite");
    }

    #[test]
    fn plain_text_passes_through() {
        let text = "plain text with unicode 你好 🎉";
        assert_eq!(sanitize(text), text);
    }

    #[test]
    fn empty_and_truncated_sequences_are_safe() {
        assert_eq!(sanitize(""), "");
        assert_eq!(sanitize("\x1b"), "");
        assert_eq!(sanitize("\x1b["), "");
        assert_eq!(sanitize("a\x1b[3"), "a");
    }

    #[test]
    fn strips_zero_width_and_directional_controls() {
        assert_eq!(sanitize("a\u{200b}b"), "ab");
        assert_eq!(sanitize("\u{202e}evil\u{202c}text"), "eviltext");
        assert_eq!(sanitize("\u{feff}BOM"), "BOM");
        assert_eq!(sanitize("a\u{200e}b\u{200f}c"), "abc");
        assert_eq!(sanitize("a\u{2060}b"), "ab");
        assert_eq!(sanitize("a\u{2066}b\u{2069}c"), "abc");
    }

    #[test]
    fn strips_replacement_character() {
        assert_eq!(sanitize("bad\u{fffd}text"), "badtext");
        assert_eq!(sanitize("\u{fffd}"), "");
    }

    #[test]
    fn keeps_joiner_chars_for_emoji_composition() {
        // ZWNJ/ZWJ are part of emoji sequences and must survive.
        assert_eq!(sanitize("👨\u{200d}👩"), "👨\u{200d}👩");
        assert_eq!(sanitize("a\u{200c}b"), "a\u{200c}b");
    }
}
