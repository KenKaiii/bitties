use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

use crate::utilities::KeepAwakeMode;

/// Switches for the capture and clipboard tools; all off until the user turns them on.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Prefs {
    pub tidy_dictation: bool,
    pub clean_links: bool,
    pub gif_clips: bool,
    pub clipboard_history: bool,
    pub shrink_images: bool,
    pub window_snap: bool,
    #[serde(deserialize_with = "lenient_mode")]
    pub keep_awake_mode: KeepAwakeMode,
    // A speech locale id such as `en_AU`; empty follows the Mac's own language and region.
    #[serde(deserialize_with = "lenient_language")]
    pub dictation_language: String,
}

/// Wire names shared by the page and the helper's `pref <name> on|off` command.
pub const NAMES: [&str; 6] = [
    "tidy-dictation",
    "clean-links",
    "gif-clips",
    "clipboard-history",
    "shrink-images",
    "window-snap",
];

// A mode from a newer or hand-edited file falls back to the default instead of losing every pref.
#[allow(clippy::unnecessary_wraps)]
fn lenient_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<KeepAwakeMode, D::Error> {
    let id = String::deserialize(deserializer).unwrap_or_default();
    Ok(KeepAwakeMode::from_id(&id).unwrap_or_default())
}

// A bad language id falls back to the Mac's language instead of losing every pref.
#[allow(clippy::unnecessary_wraps)]
fn lenient_language<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let id = String::deserialize(deserializer).unwrap_or_default();
    Ok(if valid_language(&id) {
        id
    } else {
        String::new()
    })
}

/// Locale ids only, so one can't smuggle a second command onto the helper's line.
pub fn valid_language(id: &str) -> bool {
    id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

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
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, path)
    }

    pub fn change_and_save(
        &mut self,
        path: &Path,
        change: impl FnOnce(&mut Self) -> bool,
    ) -> std::io::Result<bool> {
        let mut next = self.clone();
        if !change(&mut next) {
            return Ok(false);
        }
        next.save(path)?;
        *self = next;
        Ok(true)
    }

    pub fn get(&self, name: &str) -> Option<bool> {
        match name {
            "tidy-dictation" => Some(self.tidy_dictation),
            "clean-links" => Some(self.clean_links),
            "gif-clips" => Some(self.gif_clips),
            "clipboard-history" => Some(self.clipboard_history),
            "shrink-images" => Some(self.shrink_images),
            "window-snap" => Some(self.window_snap),
            _ => None,
        }
    }

    /// False for an unknown name, which leaves the prefs untouched.
    pub fn set(&mut self, name: &str, on: bool) -> bool {
        let slot = match name {
            "tidy-dictation" => &mut self.tidy_dictation,
            "clean-links" => &mut self.clean_links,
            "gif-clips" => &mut self.gif_clips,
            "clipboard-history" => &mut self.clipboard_history,
            "shrink-images" => &mut self.shrink_images,
            "window-snap" => &mut self.window_snap,
            _ => return false,
        };
        *slot = on;
        true
    }

    /// False for an id that isn't a locale id, which leaves the prefs untouched.
    pub fn set_dictation_language(&mut self, id: &str) -> bool {
        if !valid_language(id) {
            return false;
        }
        id.clone_into(&mut self.dictation_language);
        true
    }

    /// The helper's `language <id>` line; a bare `language` follows the Mac.
    pub fn language_command(&self) -> String {
        format!("language {}", self.dictation_language)
            .trim_end()
            .to_string()
    }

    /// One `pref <name> on|off` line per switch, then the dictation language, for the helper.
    pub fn helper_commands(&self) -> Vec<String> {
        NAMES
            .iter()
            .map(|name| {
                let on = self.get(name).unwrap_or(false);
                format!("pref {name} {}", if on { "on" } else { "off" })
            })
            .chain([self.language_command()])
            .collect()
    }

    /// `{"tidy-dictation":false,...,"keep-awake-mode":"always","dictation-language":""}` for `window.bitties.onPrefs`.
    pub fn to_page_json(&self) -> serde_json::Value {
        let mut map = NAMES
            .iter()
            .map(|name| ((*name).to_string(), self.get(name).unwrap_or(false).into()))
            .collect::<serde_json::Map<_, _>>();
        map.insert(
            "keep-awake-mode".to_string(),
            self.keep_awake_mode.id().into(),
        );
        map.insert(
            "dictation-language".to_string(),
            self.dictation_language.clone().into(),
        );
        map.into()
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
            clipboard_history: true,
            shrink_images: true,
            window_snap: false,
            keep_awake_mode: KeepAwakeMode::Hour,
            dictation_language: "fr_FR".to_string(),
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
        std::fs::write(
            &path,
            br#"{"gif_clips": true, "keep_awake_mode": "forever"}"#,
        )
        .unwrap();
        assert_eq!(
            Prefs::load(&path),
            Prefs {
                gif_clips: true,
                ..Prefs::default()
            },
            "an unknown mode only resets the mode"
        );
        assert_eq!(Prefs::default().keep_awake_mode, KeepAwakeMode::Always);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_changes_leave_the_previous_prefs_live_and_on_disk() {
        let dir = std::env::temp_dir().join(format!("bitties-retry-{}", std::process::id()));
        let path = Prefs::path(&dir);
        let mut prefs = Prefs::default();
        prefs.save(&path).unwrap();
        let tmp = path.with_extension("json.tmp");
        std::fs::create_dir(&tmp).unwrap();
        let change = |next: &mut Prefs| next.set_dictation_language("fr_FR");
        assert!(prefs.change_and_save(&path, change).is_err());
        assert_eq!(prefs, Prefs::default());
        assert_eq!(Prefs::load(&path), prefs);
        std::fs::remove_dir(tmp).unwrap();
        assert!(prefs.change_and_save(&path, change).unwrap());
        assert_eq!(Prefs::load(&path).dictation_language, "fr_FR");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn set_only_accepts_known_names() {
        let mut prefs = Prefs::default();
        assert!(prefs.set("gif-clips", true));
        assert!(prefs.set("window-snap", true));
        assert!(!prefs.set("nope", true));
        assert_eq!(
            prefs,
            Prefs {
                gif_clips: true,
                window_snap: true,
                ..Prefs::default()
            }
        );
        assert_eq!(prefs.get("shrink-images"), Some(false));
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
                "pref gif-clips off",
                "pref clipboard-history off",
                "pref shrink-images off",
                "pref window-snap off",
                "language"
            ]
        );
        assert_eq!(
            prefs.to_page_json(),
            serde_json::json!({
                "tidy-dictation": false,
                "clean-links": true,
                "gif-clips": false,
                "clipboard-history": false,
                "shrink-images": false,
                "window-snap": false,
                "keep-awake-mode": "always",
                "dictation-language": ""
            })
        );
    }

    #[test]
    fn dictation_language_takes_locale_ids_only() {
        let mut prefs = Prefs::default();
        assert!(prefs.set_dictation_language("en_AU"));
        assert_eq!(prefs.language_command(), "language en_AU");
        assert!(prefs.set_dictation_language("zh-Hant-TW"));
        assert!(!prefs.set_dictation_language("en_AU\npref gif-clips on"));
        assert!(!prefs.set_dictation_language("en AU"));
        assert_eq!(prefs.dictation_language, "zh-Hant-TW");
        assert!(prefs.set_dictation_language(""));
        assert_eq!(prefs.language_command(), "language");

        let dir = std::env::temp_dir().join(format!("bitties-lang-test-{}", std::process::id()));
        let path = Prefs::path(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            br#"{"tidy_dictation": true, "dictation_language": "en;rm"}"#,
        )
        .unwrap();
        assert_eq!(
            Prefs::load(&path),
            Prefs {
                tidy_dictation: true,
                ..Prefs::default()
            },
            "a bad language only resets the language"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
