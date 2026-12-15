use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Raise this when a release adds a setup step everyone should see, even if they finished an older one.
pub const SETUP_VERSION: u32 = 1;

/// The highest step index the page has (Hi, Allow, Shortcuts, Try it).
const LAST_STEP: u32 = 3;

/// First-run setup progress, saved in `setup.json` next to `prefs.json`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Setup {
    pub version: u32,
    pub done: bool,
    pub step: u32,
}

impl Setup {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("setup.json")
    }

    /// A missing, damaged or older file means setup runs (again) from the start.
    pub fn load(path: &Path) -> Setup {
        let saved: Option<Setup> = std::fs::read(path)
            .ok()
            .filter(|b| b.len() < 64 * 1024)
            .and_then(|b| serde_json::from_slice(&b).ok());
        match saved {
            Some(setup) if setup.version == SETUP_VERSION => Setup {
                step: setup.step.min(LAST_STEP),
                ..setup
            },
            _ => Setup {
                version: SETUP_VERSION,
                ..Setup::default()
            },
        }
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

    pub fn at_step(self, step: u32) -> Setup {
        Setup {
            version: SETUP_VERSION,
            step: step.min(LAST_STEP),
            ..self
        }
    }

    pub fn finished() -> Setup {
        Setup {
            version: SETUP_VERSION,
            done: true,
            step: 0,
        }
    }

    /// `window.bitties.onSetup({done, step, platform})`.
    pub fn page_js(self) -> String {
        let platform = if cfg!(windows) { "win32" } else { "darwin" };
        let json =
            serde_json::json!({ "done": self.done, "step": self.step, "platform": platform });
        format!("window.bitties?.onSetup({json});")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> (PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("bitties-setup-test-{name}-{}", std::process::id()));
        let path = Setup::path(&dir);
        (dir, path)
    }

    #[test]
    fn round_trip() {
        let (dir, path) = temp_path("round");
        let fresh = Setup::load(&path);
        assert_eq!(
            fresh,
            Setup {
                version: SETUP_VERSION,
                done: false,
                step: 0
            }
        );
        let midway = fresh.at_step(2);
        midway.save(&path).unwrap();
        assert_eq!(Setup::load(&path), midway);
        let tmp = path.with_extension("json.tmp");
        std::fs::create_dir(&tmp).unwrap();
        assert!(Setup::finished().save(&path).is_err());
        assert_eq!(Setup::load(&path), midway);
        std::fs::remove_dir(tmp).unwrap();
        Setup::finished().save(&path).unwrap();
        assert!(Setup::load(&path).done);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn damaged_or_old_files_start_over() {
        let (dir, path) = temp_path("damaged");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"{not json").unwrap();
        assert!(!Setup::load(&path).done);
        let old = format!(
            r#"{{"version": {}, "done": true, "step": 3}}"#,
            SETUP_VERSION - 1
        );
        std::fs::write(&path, old).unwrap();
        let loaded = Setup::load(&path);
        assert!(!loaded.done, "an older setup shows the new steps");
        assert_eq!(loaded.step, 0);
        assert_eq!(loaded.version, SETUP_VERSION);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn step_is_clamped() {
        assert_eq!(Setup::default().at_step(99).step, LAST_STEP);
        let (dir, path) = temp_path("clamp");
        std::fs::create_dir_all(&dir).unwrap();
        let far = format!(r#"{{"version": {SETUP_VERSION}, "step": 40}}"#);
        std::fs::write(&path, far).unwrap();
        assert_eq!(Setup::load(&path).step, LAST_STEP);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn permission_poll_does_not_take_a_screenshot() {
        let setup = include_str!("dictation/setup.swift");
        assert!(setup.contains("CGPreflightScreenCaptureAccess()"));
        assert!(!setup.contains("/usr/sbin/screencapture"));
    }

    #[test]
    fn page_js_names_the_platform() {
        let js = Setup::default().at_step(1).page_js();
        assert!(js.starts_with("window.bitties?.onSetup({"));
        assert!(js.contains(r#""step":1"#));
        assert!(js.contains(r#""done":false"#));
        assert!(js.contains(if cfg!(windows) { "win32" } else { "darwin" }));
    }
}
