//! The user's settings and the file they are kept in.

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::strings::Language;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Green,
    Teal,
}

impl Accent {
    pub const ALL: [Self; 7] = [
        Self::Blue,
        Self::Purple,
        Self::Pink,
        Self::Red,
        Self::Orange,
        Self::Green,
        Self::Teal,
    ];
}

/// What a double click on an entry does.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultAction {
    Paste,
    Copy,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub appearance: Appearance,
    pub accent: Accent,
    pub shortcut: String,
    pub default_action: DefaultAction,
    pub show_tray_icon: bool,
    /// Look for new versions, and install them where Magpie can.
    pub automatic_updates: bool,
    /// Zero or less keeps every entry.
    pub max_entries: i64,
    /// Zero or less keeps entries forever.
    pub retention_days: i64,
    /// Ids of applications whose copies are not recorded.
    pub excluded_apps: Vec<String>,
    /// The width and height the user gave the window.
    pub window_size: Option<(f32, f32)>,
}

/// Ctrl+Shift+V pastes in every Linux terminal, so Linux gets its own default.
pub const DEFAULT_SHORTCUT: &str = if cfg!(target_os = "linux") {
    "Ctrl+Alt+V"
} else {
    "CmdOrCtrl+Shift+V"
};

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::system(),
            appearance: Appearance::System,
            accent: Accent::Blue,
            shortcut: DEFAULT_SHORTCUT.into(),
            default_action: DefaultAction::Paste,
            show_tray_icon: true,
            automatic_updates: true,
            max_entries: -1,
            retention_days: -1,
            excluded_apps: Vec::new(),
            window_size: None,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(contents) => serde_json::from_slice(&contents).unwrap_or_else(|error| {
                log::warn!("ignoring {}: {error}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Writes next to the file and renames, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_keys_keep_their_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"accent": "pink"}"#).unwrap();
        assert_eq!(settings.accent, Accent::Pink);
        assert_eq!(settings.shortcut, DEFAULT_SHORTCUT);
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), settings);
    }
}
