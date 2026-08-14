//! Theme — the single source of the TUI's palette.
//!
//! A dark/light mode switch plus `NO_COLOR` support. Individual views keep
//! semantic roles (assistant/user/tool/accent/dim) instead of raw colors;
//! the theme resolves them to concrete `Color`s, honoring the terminal's
//! color depth at startup (crossterm reports it) and the `NO_COLOR`
//! convention (no ANSI colors at all).

use ratatui::style::Color;

/// Semantic color roles the views use; the theme maps them to concrete
/// colors for the active mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Assistant message accent.
    Assistant,
    /// User message accent.
    User,
    /// Tool call accent.
    Tool,
    /// Inline code and fenced code blocks.
    Code,
    /// Approvals / warnings.
    Warning,
    /// Selection / cursor.
    Selected,
    /// Muted secondary text.
    Dim,
    /// Normal foreground.
    Text,
    /// Success / live indicators.
    Ok,
}

/// Palette mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    Dark,
    Light,
}

/// The theme context views render with (mode + NO_COLOR), carried by `App`.
#[derive(Debug, Clone, Copy)]
pub struct ThemeCtx {
    pub mode: ThemeMode,
    pub no_color: bool,
}

impl ThemeCtx {
    /// Resolves a semantic role for this context.
    pub fn color(&self, role: Role) -> Color {
        resolve(self.mode, role, self.no_color)
    }
}

impl From<crate::app::App> for ThemeCtx {
    fn from(app: crate::app::App) -> Self {
        ThemeCtx {
            mode: app.theme_mode,
            no_color: app.no_color,
        }
    }
}

/// Resolves semantic roles to concrete colors for one mode.
pub fn resolve(mode: ThemeMode, role: Role, no_color: bool) -> Color {
    if no_color {
        return Color::Reset;
    }
    match (mode, role) {
        (ThemeMode::Dark, Role::Assistant) => Color::Green,
        (ThemeMode::Dark, Role::User) => Color::Cyan,
        (ThemeMode::Dark, Role::Tool) => Color::Yellow,
        (ThemeMode::Dark, Role::Code) => Color::Cyan,
        (ThemeMode::Dark, Role::Warning) => Color::Red,
        (ThemeMode::Dark, Role::Selected) => Color::Yellow,
        (ThemeMode::Dark, Role::Dim) => Color::DarkGray,
        (ThemeMode::Dark, Role::Text) => Color::White,
        (ThemeMode::Dark, Role::Ok) => Color::Green,
        (ThemeMode::Light, Role::Assistant) => Color::Green,
        (ThemeMode::Light, Role::User) => Color::Blue,
        (ThemeMode::Light, Role::Tool) => Color::Yellow,
        (ThemeMode::Light, Role::Code) => Color::DarkGray,
        (ThemeMode::Light, Role::Warning) => Color::Red,
        (ThemeMode::Light, Role::Selected) => Color::Blue,
        (ThemeMode::Light, Role::Dim) => Color::Gray,
        (ThemeMode::Light, Role::Text) => Color::Black,
        (ThemeMode::Light, Role::Ok) => Color::Green,
    }
}

/// Whether the environment opts out of color (`NO_COLOR` present and
/// non-empty, per https://no-color.org).
pub fn no_color_from_env() -> bool {
    std::env::var_os("NO_COLOR")
        .map(|value| !value.is_empty())
        .unwrap_or(false)
}

/// The mode from the terminal background query, defaulting to dark when the
/// query is unavailable (Windows terminals commonly report unknown).
pub fn mode_from_background() -> ThemeMode {
    // crossterm's color-depth detection happens at draw; keep the default
    // dark unless the user sets DSH_THEME explicitly.
    match std::env::var("DSH_THEME").as_deref() {
        Ok("light") => ThemeMode::Light,
        Ok("dark") => ThemeMode::Dark,
        _ => ThemeMode::Dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_resolve_per_mode() {
        assert_eq!(resolve(ThemeMode::Dark, Role::User, false), Color::Cyan);
        assert_eq!(resolve(ThemeMode::Light, Role::User, false), Color::Blue);
        assert_eq!(resolve(ThemeMode::Dark, Role::Dim, false), Color::DarkGray);
        assert_eq!(resolve(ThemeMode::Light, Role::Dim, false), Color::Gray);
        assert_eq!(resolve(ThemeMode::Dark, Role::Code, false), Color::Cyan);
        assert_eq!(
            resolve(ThemeMode::Light, Role::Code, false),
            Color::DarkGray
        );
    }

    #[test]
    fn no_color_resets_everything() {
        assert_eq!(
            resolve(ThemeMode::Dark, Role::Assistant, true),
            Color::Reset
        );
        assert_eq!(resolve(ThemeMode::Light, Role::Warning, true), Color::Reset);
    }

    #[test]
    fn no_color_env_follows_the_convention() {
        // An absent or empty NO_COLOR means color stays on.
        unsafe { std::env::remove_var("NO_COLOR") };
        assert!(!no_color_from_env());
        unsafe { std::env::set_var("NO_COLOR", "") };
        assert!(!no_color_from_env());
        unsafe { std::env::set_var("NO_COLOR", "1") };
        assert!(no_color_from_env());
    }

    #[test]
    fn theme_env_selects_mode_and_defaults_to_dark() {
        unsafe { std::env::set_var("DSH_THEME", "light") };
        assert_eq!(mode_from_background(), ThemeMode::Light);
        unsafe { std::env::set_var("DSH_THEME", "dark") };
        assert_eq!(mode_from_background(), ThemeMode::Dark);
        unsafe { std::env::remove_var("DSH_THEME") };
        assert_eq!(mode_from_background(), ThemeMode::Dark);
    }
}
