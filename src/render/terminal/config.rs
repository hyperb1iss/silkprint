//! Terminal reader configuration.
//!
//! `reader.toml` is machine-written state: last-used theme, outline visibility,
//! and glyph tier. `config.toml` is hand-edited user configuration and is only
//! read, never overwritten.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::tui::Position;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReaderConfig {
    pub theme: Option<String>,
    pub outline: Option<bool>,
    pub glyphs: Option<String>,
    /// Reading column width; `0` means the full window.
    pub measure: Option<u16>,
    /// Show PDFs in their own colors instead of the theme's.
    pub original_colors: Option<bool>,
}

impl ReaderConfig {
    /// `on_disk` with everything in it that changed from `before` to this.
    #[must_use]
    pub fn since(&self, before: &Self, on_disk: Self) -> Self {
        fn pick<T: Clone + PartialEq>(now: &T, before: &T, on_disk: T) -> T {
            if now == before { on_disk } else { now.clone() }
        }
        Self {
            theme: pick(&self.theme, &before.theme, on_disk.theme),
            outline: pick(&self.outline, &before.outline, on_disk.outline),
            glyphs: pick(&self.glyphs, &before.glyphs, on_disk.glyphs),
            measure: pick(&self.measure, &before.measure, on_disk.measure),
            original_colors: pick(
                &self.original_colors,
                &before.original_colors,
                on_disk.original_colors,
            ),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserConfig {
    pub default_theme: Option<String>,
    pub default_width: Option<u16>,
    pub color: Option<String>,
    pub pager: Option<String>,
    pub glyphs: Option<String>,
    /// Reading column width in the reader; `0` means the full window.
    pub measure: Option<u16>,
    /// Whether scrolling eases between pages. On unless turned off.
    pub motion: Option<bool>,
    pub bookmarks: BTreeMap<String, String>,
    pub keybindings: BTreeMap<String, String>,
}

#[derive(Debug, Default, Clone)]
pub struct ReaderSettings {
    pub reader: ReaderConfig,
    pub user: UserConfig,
}

/// What was open, and how far each recent document was read.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReaderSession {
    #[serde(deserialize_with = "tab_paths")]
    pub tabs: Vec<PathBuf>,
    /// Most recently read first.
    pub positions: Vec<SavedPosition>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPosition {
    pub path: PathBuf,
    pub position: Position,
}

/// Tabs used to be saved as tables, often with paths relative to wherever the
/// reader happened to start. Those can't be resolved any more, so only plain
/// paths count.
fn tab_paths<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<PathBuf>, D::Error> {
    let values = Vec::<toml::Value>::deserialize(deserializer)?;
    Ok(values
        .iter()
        .filter_map(|value| value.as_str().map(PathBuf::from))
        .collect())
}

impl ReaderSettings {
    pub fn theme(&self) -> Option<&str> {
        self.user_theme().or_else(|| self.reader_theme())
    }

    pub fn user_theme(&self) -> Option<&str> {
        self.user
            .default_theme
            .as_deref()
            .filter(|value| !value.trim().is_empty())
    }

    pub fn reader_theme(&self) -> Option<&str> {
        self.reader
            .theme
            .as_deref()
            .filter(|value| !value.trim().is_empty())
    }

    pub fn glyphs(&self) -> Option<&str> {
        self.user
            .glyphs
            .as_deref()
            .or(self.reader.glyphs.as_deref())
            .filter(|value| !value.trim().is_empty())
    }

    pub fn width(&self) -> Option<u16> {
        self.user.default_width
    }

    pub fn color(&self) -> Option<&str> {
        self.user
            .color
            .as_deref()
            .filter(|value| !value.trim().is_empty())
    }

    pub fn pager(&self) -> Option<&str> {
        self.user
            .pager
            .as_deref()
            .filter(|value| !value.trim().is_empty())
    }
}

fn project_config_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("tech", "hyperbliss", "silkprint")
        .map(|dirs| dirs.config_dir().to_path_buf())
}

fn project_data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("tech", "hyperbliss", "silkprint")
        .map(|dirs| dirs.data_dir().to_path_buf())
}

fn reader_config_path() -> Option<PathBuf> {
    project_config_dir().map(|dir| dir.join("reader.toml"))
}

fn user_config_path() -> Option<PathBuf> {
    project_config_dir().map(|dir| dir.join("config.toml"))
}

fn session_path() -> Option<PathBuf> {
    project_data_dir().map(|dir| dir.join("state.toml"))
}

fn load_toml<T>(path: Option<PathBuf>) -> T
where
    T: Default + serde::de::DeserializeOwned,
{
    let Some(path) = path else {
        return T::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

/// Load saved preferences, returning defaults if none exist or parsing fails.
pub fn load() -> ReaderConfig {
    load_toml(reader_config_path())
}

pub fn load_settings() -> ReaderSettings {
    ReaderSettings {
        reader: load(),
        user: load_toml(user_config_path()),
    }
}

pub fn load_session() -> ReaderSession {
    load_toml(session_path())
}

/// Persist preferences. Best-effort: failures (no config dir, read-only fs) are
/// silently ignored — a reader shouldn't error over a settings file.
pub fn save(config: &ReaderConfig) {
    let Some(path) = reader_config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(serialized) = toml::to_string_pretty(config) {
        let _ = std::fs::write(path, serialized);
    }
}

pub fn save_session(session: &ReaderSession) {
    let Some(path) = session_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(serialized) = toml::to_string_pretty(session) {
        let _ = std::fs::write(path, serialized);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Position, ReaderConfig, ReaderSession, ReaderSettings, SavedPosition, UserConfig};

    #[test]
    fn saving_leaves_what_others_changed() {
        let theme = |name: &str, measure| ReaderConfig {
            theme: Some(name.to_string()),
            measure: Some(measure),
            ..ReaderConfig::default()
        };
        // We made the column wider while another reader chose a theme.
        let saved = theme("nord", 120).since(&theme("nord", 88), theme("dracula", 88));
        assert_eq!(saved, theme("dracula", 120));
    }

    #[test]
    fn parses_user_config_shape() {
        let config: UserConfig = toml::from_str(
            r#"
default_theme = "silk-dark"
default_width = 96
color = "never"
pager = "less -R"
glyphs = "unicode"

[bookmarks]
docs = "/tmp/docs"

[keybindings]
quit = "q"
"#,
        )
        .expect("user config parses");

        assert_eq!(config.default_theme.as_deref(), Some("silk-dark"));
        assert_eq!(config.default_width, Some(96));
        assert_eq!(config.color.as_deref(), Some("never"));
        assert_eq!(config.pager.as_deref(), Some("less -R"));
        assert_eq!(config.glyphs.as_deref(), Some("unicode"));
        assert_eq!(
            config.bookmarks.get("docs").map(String::as_str),
            Some("/tmp/docs")
        );
        assert_eq!(
            config.keybindings.get("quit").map(String::as_str),
            Some("q")
        );
    }

    #[test]
    fn user_config_layers_above_reader_state() {
        let settings = ReaderSettings {
            reader: ReaderConfig {
                theme: Some("silkcircuit-dawn".to_string()),
                outline: Some(true),
                glyphs: Some("nerdfont".to_string()),
                ..ReaderConfig::default()
            },
            user: UserConfig {
                default_theme: Some("silk-dark".to_string()),
                glyphs: Some("unicode".to_string()),
                ..UserConfig::default()
            },
        };

        assert_eq!(settings.theme(), Some("silk-dark"));
        assert_eq!(settings.glyphs(), Some("unicode"));
    }

    #[test]
    fn sessions_survive_a_round_trip() {
        let position = Position {
            block: 12,
            offset: 3,
        };
        let session = ReaderSession {
            tabs: vec![PathBuf::from("/tmp/doc.md")],
            positions: vec![SavedPosition {
                path: PathBuf::from("/tmp/other.md"),
                position,
            }],
        };
        let saved = toml::to_string_pretty(&session).expect("serialize");
        assert_eq!(
            toml::from_str::<ReaderSession>(&saved).expect("parse"),
            session
        );
    }

    #[test]
    fn sessions_saved_by_older_versions_are_ignored_quietly() {
        let session: ReaderSession =
            toml::from_str("active_tab = 1\n\n[[tabs]]\npath = \"a.md\"\nscroll = 4\n")
                .expect("session parses");
        assert_eq!(session, ReaderSession::default());
    }
}
