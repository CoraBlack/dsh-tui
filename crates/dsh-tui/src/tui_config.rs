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
    /// The DeepSeek API key, when stored in the settings document. Plain
    /// text in the file — prefer the `.credentials.yaml` document or the
    /// environment on shared machines.
    #[serde(rename = "apiKey")]
    pub api_key: Option<String>,
    /// The credential reference for the API key in the dsh credentials
    /// document (`$DSH_HOME/.credentials.yaml`); mirrors llm-deepseek's
    /// `apiKeyEnv`. Defaults to `DEEPSEEK_API_KEY`.
    #[serde(rename = "apiKeyEnv")]
    pub api_key_env: Option<String>,
}

/// The default credential reference for the API key (mirrors
/// llm-deepseek's `DEFAULT_API_KEY_ENV`).
pub const DEFAULT_API_KEY_ENV: &str = "DEEPSEEK_API_KEY";

impl TuiConfig {
    /// The credential reference the API key resolves from.
    pub fn credential_ref(&self) -> &str {
        self.api_key_env.as_deref().unwrap_or(DEFAULT_API_KEY_ENV)
    }

    /// Loads the settings document: `$DSH_TUI_CONFIG` when set, otherwise
    /// the dsh settings document under the harness home (`$DSH_HOME`, else
    /// `~/.dsh`). A missing document is an empty config; a malformed one
    /// returns the parse error.
    pub fn load() -> Result<TuiConfig, String> {
        let explicit = std::env::var_os("DSH_TUI_CONFIG").map(PathBuf::from);
        Self::load_at(explicit.as_deref(), dsh_home_dir().as_deref())
    }

    /// Loads from explicit or home-anchored candidates; explicit wins when
    /// it names an existing file.
    fn load_at(explicit: Option<&Path>, home: Option<&Path>) -> Result<TuiConfig, String> {
        if let Some(path) = explicit {
            if path.is_file() {
                return Self::load_from(path);
            }
        }
        if let Some(path) = home.and_then(settings_document_at) {
            return Self::load_from(&path);
        }
        Ok(TuiConfig::default())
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

    /// The API key for this run, resolved the way dsh resolves it: the
    /// credentials document first (`$DSH_HOME/.credentials.yaml`, keyed by
    /// the configured `apiKeyEnv` reference), then the inherited environment
    /// under that reference name, then the settings `tui.apiKey` as the
    /// least-preferred fallback.
    pub fn resolve_api_key(&self) -> Option<String> {
        self.resolve_api_key_at(dsh_home_dir().as_deref())
    }

    fn resolve_api_key_at(&self, home: Option<&Path>) -> Option<String> {
        // 1. dsh credentials document — the native secret store.
        if let Some(home) = home {
            let path = home.join(".credentials.yaml");
            if let Ok(content) = std::fs::read_to_string(&path) {
                if let Ok(entries) = parse_credentials(&content) {
                    for (name, value) in entries {
                        if name == self.credential_ref() {
                            return Some(value);
                        }
                    }
                }
            }
        }
        // 2. Inherited environment, under the configured reference name (the
        // default `DEEPSEEK_API_KEY` is what llm-deepseek's ambient layer
        // reads).
        let ref_name = self.credential_ref();
        if let Some(key) = std::env::var_os(ref_name) {
            let key = key.to_string_lossy().trim().to_string();
            if !key.is_empty() {
                return Some(key);
            }
        }
        // 3. settings `tui.apiKey` (plain text in the settings document).
        self.api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string)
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

/// The dsh settings document under one harness home: the first existing of
/// `settings.yaml`, `settings.yml`, `settings.json`.
fn settings_document_at(home: &Path) -> Option<PathBuf> {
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

/// The harness home: `$DSH_HOME`, else the user home's `.dsh`.
fn dsh_home_dir() -> Option<PathBuf> {
    match std::env::var_os("DSH_HOME") {
        Some(home) => Some(PathBuf::from(home)),
        None => user_home_dir().map(|home| home.join(".dsh")),
    }
}

/// Parses one dsh credentials document (`$DSH_HOME/.credentials.yaml`): a
/// strict top-level mapping of POSIX credential references to non-empty
/// string values. A non-mapping root is an error; empty values are skipped
/// (an absent key and an empty key are the same "not stored" state here).
pub fn parse_credentials(content: &str) -> Result<Vec<(String, String)>, String> {
    let root: serde_yaml::Value =
        serde_yaml::from_str(content).map_err(|e| format!("parse credentials: {e}"))?;
    let serde_yaml::Value::Mapping(mapping) = &root else {
        return Err("credentials document must be a mapping of reference to value".into());
    };
    let mut entries = Vec::new();
    for (key, value) in mapping {
        let Some(key) = key.as_str() else {
            return Err("credential reference must be a string key".into());
        };
        match value {
            serde_yaml::Value::String(value) if !value.is_empty() => {
                entries.push((key.to_string(), value.clone()));
            }
            serde_yaml::Value::String(_) => {} // empty: treated as not stored
            _ => {
                return Err(format!("credential {key:?} must have a string value"));
            }
        }
    }
    Ok(entries)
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
        let config = TuiConfig::load_at(None, Some(&dir)).expect("missing is empty");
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
    fn explicit_document_wins_over_the_home_document() {
        let dir = temp_dir();
        let explicit = dir.join("explicit.yaml");
        std::fs::write(&explicit, "tui:\n  provider: from-explicit\n").unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("settings.yaml"), "tui:\n  provider: from-home\n").unwrap();
        // `$DSH_TUI_CONFIG` maps to the explicit candidate in load().
        let config = TuiConfig::load_at(Some(&explicit), Some(&home)).expect("explicit wins");
        assert_eq!(config.provider.as_deref(), Some("from-explicit"));
        let config = TuiConfig::load_at(None, Some(&home)).expect("home document");
        assert_eq!(config.provider.as_deref(), Some("from-home"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_section_accepts_api_key_and_api_key_env() {
        let dir = temp_dir();
        let path = dir.join("settings.yaml");
        std::fs::write(
            &path,
            "tui:\n  apiKey: sk-settings\n  apiKeyEnv: MY_DEEPSEEK_KEY\n",
        )
        .unwrap();
        let config = TuiConfig::load_from(&path).expect("load yaml");
        assert_eq!(config.api_key.as_deref(), Some("sk-settings"));
        assert_eq!(config.api_key_env.as_deref(), Some("MY_DEEPSEEK_KEY"));
        assert_eq!(config.credential_ref(), "MY_DEEPSEEK_KEY");
        assert_eq!(TuiConfig::default().credential_ref(), "DEEPSEEK_API_KEY");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn credentials_document_parses_strictly() {
        let entries = parse_credentials(
            "# one credential per line\nDEEPSEEK_API_KEY: sk-abc\nOTHER_KEY: \"quoted\"\nEMPTY: \"\"\n",
        )
        .expect("parse");
        assert_eq!(
            entries,
            vec![
                ("DEEPSEEK_API_KEY".to_string(), "sk-abc".to_string()),
                ("OTHER_KEY".to_string(), "quoted".to_string()),
            ],
            "empty values are skipped, comments ignored"
        );
        assert!(
            parse_credentials("just a string").is_err(),
            "non-mapping root"
        );
        assert!(
            parse_credentials("KEY: [1, 2]").is_err(),
            "non-string value"
        );
    }

    #[test]
    fn resolve_api_key_prefers_credentials_then_env_then_settings() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let config = TuiConfig {
            api_key: Some("sk-settings".into()),
            ..TuiConfig::default()
        };
        // Settings-only: the fallback applies (no other test touches
        // DEEPSEEK_API_KEY, so the inherited env is safe to clear here).
        unsafe { std::env::remove_var("DEEPSEEK_API_KEY") };
        assert_eq!(
            config.resolve_api_key_at(Some(&dir)).as_deref(),
            Some("sk-settings")
        );
        // Credentials document wins over both.
        std::fs::write(
            dir.join(".credentials.yaml"),
            "DEEPSEEK_API_KEY: sk-credentials\n",
        )
        .unwrap();
        assert_eq!(
            config.resolve_api_key_at(Some(&dir)).as_deref(),
            Some("sk-credentials"),
            "credentials > env > settings"
        );
        unsafe {
            std::env::set_var("DEEPSEEK_API_KEY", "sk-env");
        }
        assert_eq!(
            config.resolve_api_key_at(Some(&dir)).as_deref(),
            Some("sk-credentials"),
            "credentials still wins over the environment"
        );
        std::fs::remove_file(dir.join(".credentials.yaml")).unwrap();
        assert_eq!(
            config.resolve_api_key_at(Some(&dir)).as_deref(),
            Some("sk-env"),
            "env applies once the credentials document is gone"
        );
        unsafe {
            std::env::remove_var("DEEPSEEK_API_KEY");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
