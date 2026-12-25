//! What the program remembers besides the sessions.

use std::fs;
use std::io;
use std::path::Path;

use dir_sync_core::compare::Mode;
use dir_sync_core::glob::DEFAULT_EXCLUDES;
use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `None` follows the system.
    pub lang: Option<Lang>,
    pub mode: Mode,
    pub excludes: Vec<String>,
    pub backup: bool,
    pub verify: bool,
    /// The session that was open when the program closed.
    pub open_session: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lang: None,
            mode: Mode::default(),
            excludes: default_excludes(),
            backup: true,
            verify: false,
            open_session: None,
        }
    }
}

pub fn default_excludes() -> Vec<String> {
    DEFAULT_EXCLUDES.map(String::from).to_vec()
}

impl Settings {
    /// Falls back to the defaults if the file is missing or damaged.
    pub fn load(path: &Path) -> Self {
        let raw = fs::read(path).unwrap_or_default();
        serde_json::from_slice(&raw).unwrap_or_default()
    }

    /// Writes a new file first, so that a crash cannot leave half of it.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let fresh = path.with_extension("new");
        fs::write(&fresh, serde_json::to_vec_pretty(self)?)?;
        fs::rename(fresh, path)
    }

    pub fn language(&self) -> Lang {
        self.lang
            .unwrap_or_else(|| Lang::for_locale(&sys_locale::get_locale().unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        let settings = Settings {
            lang: Some(Lang::Ru),
            mode: Mode::Full,
            backup: false,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        assert_eq!(settings.language(), Lang::Ru);
        fs::write(&path, r#"{"verify": true}"#).unwrap();
        assert!(
            Settings::load(&path).verify,
            "unknown and missing fields are fine"
        );
        fs::write(&path, "{").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        // Whatever the system speaks, there is an answer.
        let _ = Settings::default().language();
    }
}
