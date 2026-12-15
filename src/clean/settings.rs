use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Notify when memory is tight, the machine is hot, or the CPU stays pegged.
    pub alerts: bool,
    /// Groups the user asked Clean to leave alone.
    pub ignored: Vec<String>,
    /// Deep clean pre-ticks things unused for this many days.
    pub deep_clean_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            alerts: true,
            ignored: Vec::new(),
            deep_clean_days: DEFAULT_DEEP_CLEAN_DAYS,
        }
    }
}

const MAX_IGNORED: usize = 500;
pub const DEFAULT_DEEP_CLEAN_DAYS: u32 = 90;
/// The choices the tab offers: one, three or six months.
pub const DEEP_CLEAN_DAYS: &[u32] = &[30, 90, 180];

impl Settings {
    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join("clean-settings.json")
    }

    pub fn load(path: &Path) -> Settings {
        std::fs::read(path)
            .ok()
            .filter(|b| b.len() < 1024 * 1024)
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .map(Settings::sanitized)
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

    pub fn sanitized(mut self) -> Settings {
        self.ignored.retain(|k| !k.is_empty() && k.len() <= 1024);
        self.ignored.dedup();
        // Newest are pushed last; drop the oldest so a fresh "Ignore" sticks.
        let extra = self.ignored.len().saturating_sub(MAX_IGNORED);
        self.ignored.drain(..extra);
        if !DEEP_CLEAN_DAYS.contains(&self.deep_clean_days) {
            self.deep_clean_days = DEFAULT_DEEP_CLEAN_DAYS;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("bitties-clean-test-{}", std::process::id()));
        let path = Settings::path(&dir);
        assert_eq!(Settings::load(&path), Settings::default());
        let s = Settings {
            alerts: false,
            ignored: vec!["app:/x".into()],
            deep_clean_days: 30,
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        // Missing fields fall back to defaults; Butters-only fields are ignored.
        std::fs::write(&path, br#"{"alerts": false, "sounds": true}"#).unwrap();
        assert_eq!(
            Settings::load(&path),
            Settings {
                alerts: false,
                ..Settings::default()
            }
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deep_clean_cutoff_is_one_of_the_offered_choices() {
        let odd = Settings {
            deep_clean_days: 7,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(odd.deep_clean_days, DEFAULT_DEEP_CLEAN_DAYS);
        let six = Settings {
            deep_clean_days: 180,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(six.deep_clean_days, 180);
    }
}

#[cfg(test)]
mod ignored_cap_tests {
    use super::*;

    #[test]
    fn full_ignore_list_keeps_the_newest() {
        let s = Settings {
            ignored: (0..=MAX_IGNORED).map(|i| format!("app:/{i}")).collect(),
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(s.ignored.len(), MAX_IGNORED);
        assert_eq!(s.ignored.last().unwrap(), &format!("app:/{MAX_IGNORED}"));
        assert_eq!(s.ignored.first().unwrap(), "app:/1");
    }
}
