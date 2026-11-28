use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Switches for the capture and clipboard tools; all off until the user turns them on.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Prefs {
    pub tidy_dictation: bool,
    pub clean_links: bool,
    pub gif_clips: bool,
}

/// Wire names shared by the page and the helper's `pref <name> on|off` command.
pub const NAMES: [&str; 3] = ["tidy-dictation", "clean-links", "gif-clips"];

impl Prefs {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("prefs.json")
    }

    pub fn load(path: &Path) -> Prefs {
        std::fs::read(path)
            .ok()
            .filter(|b| b.len() < 64 * 1024)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Writes to a temp file and renames it, so a crash can't leave half a file.
    pub fn save(self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&self).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, path)
    }

    pub fn get(self, name: &str) -> Option<bool> {
        match name {
            "tidy-dictation" => Some(self.tidy_dictation),
            "clean-links" => Some(self.clean_links),
            "gif-clips" => Some(self.gif_clips),
            _ => None,
        }
    }

    /// False for an unknown name, which leaves the prefs untouched.
    pub fn set(&mut self, name: &str, on: bool) -> bool {
        let slot = match name {
            "tidy-dictation" => &mut self.tidy_dictation,
            "clean-links" => &mut self.clean_links,
            "gif-clips" => &mut self.gif_clips,
            _ => return false,
        };
        *slot = on;
        true
    }

    /// One `pref <name> on|off` line per switch, for the helper.
    pub fn helper_commands(self) -> Vec<String> {
        NAMES
            .iter()
            .map(|name| {
                let on = self.get(name).unwrap_or(false);
                format!("pref {name} {}", if on { "on" } else { "off" })
            })
            .collect()
    }

    /// `{"tidy-dictation":false,...}` for `window.bitties.onPrefs`.
    pub fn to_page_json(self) -> serde_json::Value {
        NAMES
            .iter()
            .map(|name| ((*name).to_string(), self.get(name).unwrap_or(false).into()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("bitties-prefs-test-{}", std::process::id()));
        let path = Prefs::path(&dir);
        assert_eq!(Prefs::load(&path), Prefs::default());
        let prefs = Prefs {
            tidy_dictation: true,
            clean_links: false,
            gif_clips: true,
        };
        prefs.save(&path).unwrap();
        assert_eq!(Prefs::load(&path), prefs);
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(Prefs::load(&path), Prefs::default());
        std::fs::write(&path, br#"{"clean_links": true, "future": 1}"#).unwrap();
        assert_eq!(
            Prefs::load(&path),
            Prefs {
                clean_links: true,
                ..Prefs::default()
            }
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn set_only_accepts_known_names() {
        let mut prefs = Prefs::default();
        assert!(prefs.set("gif-clips", true));
        assert!(!prefs.set("nope", true));
        assert_eq!(
            prefs,
            Prefs {
                gif_clips: true,
                ..Prefs::default()
            }
        );
        assert_eq!(prefs.get("nope"), None);
    }

    #[test]
    fn helper_and_page_see_every_switch() {
        let prefs = Prefs {
            clean_links: true,
            ..Prefs::default()
        };
        assert_eq!(
            prefs.helper_commands(),
            [
                "pref tidy-dictation off",
                "pref clean-links on",
                "pref gif-clips off"
            ]
        );
        assert_eq!(
            prefs.to_page_json(),
            serde_json::json!({ "tidy-dictation": false, "clean-links": true, "gif-clips": false })
        );
    }
}
