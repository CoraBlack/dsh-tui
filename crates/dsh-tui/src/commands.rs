//! Slash-command parsing — a pure function of the submitted input line.
//!
//! A line starting with `/` is a command, never a prompt: the submit path
//! routes recognized commands to their handlers and shows a hint for unknown
//! ones without sending anything to the model.

/// One recognized slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Show the command list in the status bar.
    Help,
    /// Quit the application.
    Quit,
    /// Switch the session's approval policy through the bridge.
    Policy { policy: String },
    /// Switch the palette mode locally (overrides `DSH_THEME` for the run).
    Theme { mode: crate::theme::ThemeMode },
    /// Open the session-list overlay (same as Ctrl+R).
    Sessions,
    /// Pin a new title for the active (live) session through the bridge.
    Rename { title: String },
}

/// Parses a submitted line into a command. Plain text (no leading `/`), an
/// empty or malformed command, an unknown name, or a known name with the
/// wrong arguments all yield `None` — the caller shows a hint and sends
/// nothing.
pub fn parse_command(text: &str) -> Option<Command> {
    let rest = text.strip_prefix('/')?;
    if rest.starts_with(char::is_whitespace) {
        return None;
    }
    let mut parts = rest.split_whitespace();
    let name = parts.next()?;
    let args: Vec<&str> = parts.collect();
    match (name, args.as_slice()) {
        ("help", []) => Some(Command::Help),
        ("quit", []) => Some(Command::Quit),
        ("policy", [policy]) if *policy == "ask" || *policy == "never" => Some(Command::Policy {
            policy: (*policy).to_string(),
        }),
        ("theme", ["dark"]) => Some(Command::Theme {
            mode: crate::theme::ThemeMode::Dark,
        }),
        ("theme", ["light"]) => Some(Command::Theme {
            mode: crate::theme::ThemeMode::Light,
        }),
        ("sessions", []) => Some(Command::Sessions),
        // The title is the rest of the line, so multi-word titles survive
        // the whitespace split by rejoining.
        ("rename", args) if !args.is_empty() => Some(Command::Rename {
            title: args.join(" "),
        }),
        _ => None,
    }
}

/// All recognized command lines, for the live input hint and `/help`.
pub const COMMAND_LINES: [&str; 8] = [
    "/help",
    "/quit",
    "/policy ask",
    "/policy never",
    "/theme dark",
    "/theme light",
    "/sessions",
    "/rename <title>",
];

/// The live hint shown while typing: the command lines matching the current
/// prefix. `None` when the input is not a command (`/`-prefixed single-line
/// text); `Some([])` means a command prefix with no match (show unknown).
pub fn suggest(text: &str) -> Option<Vec<&'static str>> {
    if !text.starts_with('/') || text.contains('\n') {
        return None;
    }
    Some(
        COMMAND_LINES
            .iter()
            .copied()
            .filter(|line| line.starts_with(text))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_and_quit_parse_without_arguments() {
        assert_eq!(parse_command("/help"), Some(Command::Help));
        assert_eq!(parse_command("/quit"), Some(Command::Quit));
    }

    #[test]
    fn policy_accepts_both_policies() {
        assert_eq!(
            parse_command("/policy ask"),
            Some(Command::Policy {
                policy: "ask".into()
            })
        );
        assert_eq!(
            parse_command("/policy never"),
            Some(Command::Policy {
                policy: "never".into()
            })
        );
    }

    #[test]
    fn theme_and_sessions_parse() {
        assert_eq!(
            parse_command("/theme dark"),
            Some(Command::Theme {
                mode: crate::theme::ThemeMode::Dark
            })
        );
        assert_eq!(
            parse_command("/theme light"),
            Some(Command::Theme {
                mode: crate::theme::ThemeMode::Light
            })
        );
        assert_eq!(parse_command("/sessions"), Some(Command::Sessions));
    }

    #[test]
    fn rename_keeps_multi_word_titles_and_rejects_empty() {
        assert_eq!(
            parse_command("/rename plan the next sprint"),
            Some(Command::Rename {
                title: "plan the next sprint".into()
            })
        );
        assert_eq!(parse_command("/rename"), None, "missing title");
        assert_eq!(
            parse_command("/rename   spaced   out"),
            Some(Command::Rename {
                title: "spaced out".into()
            })
        );
    }

    #[test]
    fn plain_text_and_empty_lines_are_not_commands() {
        assert_eq!(parse_command("hello"), None);
        assert_eq!(parse_command(""), None);
        assert_eq!(parse_command("/"), None);
    }

    #[test]
    fn unknown_commands_and_unknown_policies_are_rejected() {
        assert_eq!(parse_command("/unknown"), None);
        assert_eq!(parse_command("/policy sometimes"), None);
        assert_eq!(parse_command("/policy"), None, "missing argument");
        assert_eq!(parse_command("/theme auto"), None, "unknown theme");
        assert_eq!(parse_command("/theme"), None, "missing theme");
        assert_eq!(parse_command("/sessions now"), None, "extra argument");
    }

    #[test]
    fn extra_or_missing_arguments_are_rejected() {
        assert_eq!(parse_command("/help now"), None);
        assert_eq!(parse_command("/quit please"), None);
        assert_eq!(parse_command("/policy ask now"), None);
    }

    #[test]
    fn leading_space_is_not_a_command() {
        assert_eq!(parse_command(" /help"), None);
    }

    #[test]
    fn names_are_case_sensitive() {
        assert_eq!(parse_command("/HELP"), None);
        assert_eq!(parse_command("/Policy never"), None);
    }

    #[test]
    fn whitespace_between_slash_and_name_is_rejected() {
        assert_eq!(parse_command("/ help"), None);
    }

    #[test]
    fn suggest_matches_prefixes_and_plain_text_is_none() {
        assert_eq!(suggest("hello"), None);
        assert_eq!(suggest(""), None);
        assert_eq!(suggest("/multi\nline"), None);
    }

    #[test]
    fn suggest_filters_command_lines() {
        assert_eq!(
            suggest("/"),
            Some(vec![
                "/help",
                "/quit",
                "/policy ask",
                "/policy never",
                "/theme dark",
                "/theme light",
                "/sessions",
                "/rename <title>"
            ])
        );
        assert_eq!(suggest("/p"), Some(vec!["/policy ask", "/policy never"]));
        assert_eq!(suggest("/policy a"), Some(vec!["/policy ask"]));
        assert_eq!(suggest("/t"), Some(vec!["/theme dark", "/theme light"]));
        assert_eq!(suggest("/help"), Some(vec!["/help"]));
    }

    #[test]
    fn suggest_reports_unknown_prefix_as_empty() {
        assert_eq!(suggest("/zzz"), Some(vec![]));
        assert_eq!(suggest("/policy x"), Some(vec![]));
    }
}
