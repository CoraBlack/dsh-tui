//! TUI configuration, natively hosted in the dsh settings document.
//!
//! The TUI reads its options from the same file the dsh settings-file
//! provider manages — `$DSH_HOME/settings.yaml` (or `.yml`/`.json`), with
//! `$DSH_HOME` defaulting to `~/.dsh` — under the top-level `tui:` section,
//! exactly like any other dsh settings namespace. `$DSH_TUI_CONFIG` points
//! at an explicit document instead. Missing documents yield an empty
//! config; malformed documents report the error and yield an empty config
//! (the caller logs it and continues with defaults).

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The `tui:` settings section.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TuiConfig {
    /// Provider route for fresh and resumed sessions.
    pub provider: Option<String>,
    /// Model name for fresh and resumed sessions.
    pub model: Option<String>,
    /// Optional output-token cap.
    #[serde(rename = "maxTokens")]
    pub max_tokens: Option<u64>,
    /// Palette mode; the `DSH_THEME` environment variable still wins.
    pub theme: Option<String>,
    /// Session working directory (same as `--cwd`).
    pub cwd: Option<PathBuf>,
    /// Runtime cordis.yml (same as `--config`).
    pub config: Option<PathBuf>,
}

impl TuiConfig {
    /// Loads the settings document: `$DSH_TUI_CONFIG` when set, otherwise
    /// `$DSH_HOME/settings.{yaml,yml,json}` (`$DSH_HOME` defaults to
    /// `~/.dsh`). A missing document is an empty config; a malformed one
    /// returns the parse error.
    pub fn load() -> Result<TuiConfig, String> {
        match std::env::var_os("DSH_TUI_CONFIG") {
            Some(path) => {
                let path = PathBuf::from(path);
                if path.is_file() {
                    Self::load_from(&path)
                } else {
                    Ok(TuiConfig::default())
                }
            }
            None => match dsh_settings_document() {
                Some(path) if path.is_file() => Self::load_from(&path),
                _ => Ok(TuiConfig::default()),
            },
        }
    }

    /// Parses one settings document, taking the `tui:` section.
    pub fn load_from(path: &Path) -> Result<TuiConfig, String> {
        let content =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let root: serde_yaml::Value = match extension_format(path) {
            Some("yaml") => serde_yaml::from_str(&content)
                .map_err(|e| format!("parse {}: {e}", path.display()))?,
            Some("json") => {
                let json: serde_json::Value = serde_json::from_str(&content)
                    .map_err(|e| format!("parse {}: {e}", path.display()))?;
                serde_yaml::to_value(&json).expect("json to yaml value")
            }
            other => return Err(format!("unsupported settings extension: {other:?}")),
        };
        let section = root.get("tui").unwrap_or(&serde_yaml::Value::Null);
        serde_yaml::from_value(section.clone())
            .map_err(|e| format!("tui section in {}: {e}", path.display()))
    }
}

/// The extension of a settings document, when it names a supported format.
fn extension_format(path: &Path) -> Option<&str> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("yaml") | Some("yml") => Some("yaml"),
        Some("json") => Some("json"),
        _ => None,
    }
}

/// The dsh settings document path: `$DSH_HOME/settings.yaml` with
/// `$DSH_HOME` defaulting to the user home's `.dsh`. The first existing
/// extension wins (yaml, yml, json).
fn dsh_settings_document() -> Option<PathBuf> {
    let home = std::env::var_os("DSH_HOME")
        .map(PathBuf::from)
        .or_else(user_home_dir)?;
    let home = if std::env::var_os("DSH_HOME").is_some() {
        home
    } else {
        home.join(".dsh")
    };
    for ext in ["settings.yaml", "settings.yml", "settings.json"] {
        let candidate = home.join(ext);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// The user's home directory (`USERPROFILE` on Windows, `HOME` elsewhere).
fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var_os(key).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dsh-tui-config-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_the_tui_section_from_yaml() {
        let dir = temp_dir();
        let path = dir.join("settings.yaml");
        std::fs::write(
            &path,
            "tui:\n  provider: deepseek-official\n  model: deepseek-v4-flash\n  maxTokens: 4096\n  theme: light\n  cwd: /work\n",
        )
        .unwrap();
        let config = TuiConfig::load_from(&path).expect("load yaml");
        assert_eq!(config.provider.as_deref(), Some("deepseek-official"));
        assert_eq!(config.model.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(config.max_tokens, Some(4096));
        assert_eq!(config.theme.as_deref(), Some("light"));
        assert_eq!(config.cwd.as_deref(), Some(Path::new("/work")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_the_tui_section_from_json() {
        let dir = temp_dir();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"tui": {"provider": "deepseek-official", "model": "deepseek-v4-flash"}}"#,
        )
        .unwrap();
        let config = TuiConfig::load_from(&path).expect("load json");
        assert_eq!(config.provider.as_deref(), Some("deepseek-official"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_document_is_an_error_from_load_from_but_empty_from_load() {
        let dir = temp_dir();
        assert!(
            TuiConfig::load_from(&dir.join("absent.yaml")).is_err(),
            "explicit load_from reports a missing file"
        );
        // The default-document loader treats absence as an empty config.
        unsafe {
            std::env::remove_var("DSH_TUI_CONFIG");
            std::env::set_var("DSH_HOME", &dir);
        }
        let config = TuiConfig::load().expect("missing default document is empty");
        unsafe {
            std::env::remove_var("DSH_HOME");
        }
        assert!(config.provider.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_and_foreign_sections_are_reported_or_empty() {
        let dir = temp_dir();
        let bad = dir.join("bad.yaml");
        std::fs::write(&bad, "tui: [not, a, map]").unwrap();
        assert!(
            TuiConfig::load_from(&bad).is_err(),
            "non-map section errors"
        );
        let foreign = dir.join("foreign.yaml");
        std::fs::write(&foreign, "other: {x: 1}").unwrap();
        let config = TuiConfig::load_from(&foreign).expect("no tui section");
        assert!(config.provider.is_none());
        let unsupported = dir.join("settings.toml");
        std::fs::write(&unsupported, "[tui]").unwrap();
        assert!(
            TuiConfig::load_from(&unsupported).is_err(),
            "unsupported extension"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsh_tui_config_env_wins_over_dsh_home() {
        let dir = temp_dir();
        let explicit = dir.join("explicit.yaml");
        std::fs::write(&explicit, "tui:\n  provider: from-explicit\n").unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("settings.yaml"), "tui:\n  provider: from-home\n").unwrap();
        unsafe {
            std::env::set_var("DSH_TUI_CONFIG", &explicit);
            std::env::set_var("DSH_HOME", &home);
        }
        let config = TuiConfig::load().expect("load with env");
        unsafe {
            std::env::remove_var("DSH_TUI_CONFIG");
            std::env::remove_var("DSH_HOME");
        }
        assert_eq!(config.provider.as_deref(), Some("from-explicit"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
