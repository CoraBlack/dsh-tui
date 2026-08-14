//! Keybindings — crossterm key events mapped to app actions.
//!
//! The mapping is a pure function of the key event so it is unit-testable
//! without a terminal. Enter submits, Alt+Enter inserts a newline, Up/Down
//! walk the input history, ^U/^D scroll the conversation, End jumps to the
//! latest content, ^C interrupts: the loop cancels a running turn on the
//! first press and quits on the second.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

/// One semantic action the TUI can take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Submit the input buffer as a prompt.
    Submit,
    /// Insert a newline into the input buffer.
    Newline,
    /// Walk to the previous input-history entry.
    HistoryPrev,
    /// Walk to the next input-history entry.
    HistoryNext,
    /// Scroll the conversation toward older content.
    ScrollUp,
    /// Scroll the conversation toward newer content.
    ScrollDown,
    /// Jump the conversation to the latest content.
    ScrollBottom,
    /// Interrupt: the loop cancels a running turn first, quits second.
    Quit,
    /// Toggle the session list overlay (Ctrl+R).
    ToggleSessionList,
    /// Toggle the latest assistant reasoning (Tab).
    ToggleReasoning,
    /// The key is not bound.
    None,
}

/// Maps a key event to an action; modifier-aware.
pub fn map_key(key: KeyEvent) -> Action {
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Enter => {
            if alt {
                Action::Newline
            } else {
                Action::Submit
            }
        }
        KeyCode::Up => Action::HistoryPrev,
        KeyCode::Down => Action::HistoryNext,
        KeyCode::End => Action::ScrollBottom,
        KeyCode::Char('u') if ctrl => Action::ScrollUp,
        KeyCode::Char('d') if ctrl => Action::ScrollDown,
        KeyCode::Char('c') if ctrl => Action::Quit,
        KeyCode::Char('r') if ctrl => Action::ToggleSessionList,
        KeyCode::Tab => Action::ToggleReasoning,
        _ => Action::None,
    }
}

/// Maps a terminal event to an action; only key events map.
pub fn map_event(event: &Event) -> Action {
    match event {
        Event::Key(key) => map_key(*key),
        _ => Action::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn enter_submits_and_alt_enter_newlines() {
        assert_eq!(
            map_key(key(KeyCode::Enter, KeyModifiers::NONE)),
            Action::Submit
        );
        assert_eq!(
            map_key(key(KeyCode::Enter, KeyModifiers::ALT)),
            Action::Newline
        );
    }

    #[test]
    fn arrows_walk_history() {
        assert_eq!(
            map_key(key(KeyCode::Up, KeyModifiers::NONE)),
            Action::HistoryPrev
        );
        assert_eq!(
            map_key(key(KeyCode::Down, KeyModifiers::NONE)),
            Action::HistoryNext
        );
    }

    #[test]
    fn ctrl_keys_scroll_and_quit() {
        assert_eq!(
            map_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL)),
            Action::ScrollUp
        );
        assert_eq!(
            map_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Action::ScrollDown
        );
        assert_eq!(
            map_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
        assert_eq!(
            map_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            Action::ToggleSessionList
        );
        assert_eq!(
            map_key(key(KeyCode::Tab, KeyModifiers::NONE)),
            Action::ToggleReasoning
        );
        assert_eq!(
            map_key(key(KeyCode::End, KeyModifiers::NONE)),
            Action::ScrollBottom
        );
    }

    #[test]
    fn unmodified_characters_are_unbound() {
        assert_eq!(
            map_key(key(KeyCode::Char('a'), KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(map_key(key(KeyCode::Esc, KeyModifiers::NONE)), Action::None);
        assert_eq!(
            map_key(key(KeyCode::Char('u'), KeyModifiers::NONE)),
            Action::None
        );
    }

    #[test]
    fn non_key_events_are_unbound() {
        assert_eq!(map_event(&Event::Resize(80, 24)), Action::None);
        assert_eq!(map_event(&Event::FocusGained), Action::None);
    }
}
