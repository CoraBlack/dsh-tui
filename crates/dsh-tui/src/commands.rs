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
        _ => None,
    }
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
}
