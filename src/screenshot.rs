use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// ⇧⌘4 drags an area (Space still switches to a window); ⇧⌘5 goes straight to picking a window.
/// ⇧⌘2 drags an area to read its text; ⌥⇧⌘4 drags an area for an AI agent (image plus path).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub enum Mode {
    Area,
    Window,
    Text,
    Agent,
}

/// Agent shots and their paths stay on the clipboard for a day, then get swept.
pub const AGENT_SHOT_MAX_AGE: Duration = Duration::from_hours(24);

/// The helper's answer to `pick <mode>`, from Bitties' own drawn picker on macOS.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Pick {
    /// Global points from the top-left of the main screen.
    Area {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    Window(u32),
    Cancelled,
    /// No Screen Recording yet, so macOS's own picker is used instead.
    Unavailable,
}

/// The helper command that opens the picker for `mode`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn pick_command(mode: Mode) -> &'static str {
    match mode {
        Mode::Area => "pick area",
        Mode::Window => "pick window",
        Mode::Text => "pick text",
        Mode::Agent => "pick agent",
    }
}

/// `picked` (`area x y w h` or `window <id>`), `pick-cancelled` or `pick-unavailable`; None for other events.
/// A garbled pick counts as cancelled, so the screenshot never hangs waiting.
pub fn parse_pick(kind: &str, text: &str) -> Option<Pick> {
    match kind {
        "pick-cancelled" => Some(Pick::Cancelled),
        "pick-unavailable" => Some(Pick::Unavailable),
        "picked" => Some(parse_picked(text).unwrap_or(Pick::Cancelled)),
        _ => None,
    }
}

fn parse_picked(text: &str) -> Option<Pick> {
    let mut words = text.split(' ');
    match words.next()? {
        "area" => {
            let numbers: Vec<i32> = words.map(|word| word.parse().ok()).collect::<Option<_>>()?;
            let [x, y, width, height] = numbers[..] else {
                return None;
            };
            (width > 0 && height > 0).then_some(Pick::Area {
                x,
                y,
                width,
                height,
            })
        }
        "window" => {
            let id = words.next()?.parse().ok()?;
            words.next().is_none().then_some(Pick::Window(id))
        }
        _ => None,
    }
}

// -x silences macOS's own shutter sound; Bitties plays its own, quieter one. None: nothing to capture.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn capture_args(mode: Mode, pick: Pick) -> Option<Vec<String>> {
    let args: Vec<String> = match pick {
        Pick::Area {
            x,
            y,
            width,
            height,
        } => vec![
            "-x".into(),
            "-R".into(),
            format!("{x},{y},{width},{height}"),
        ],
        Pick::Window(id) => vec!["-x".into(), "-l".into(), id.to_string()],
        Pick::Unavailable if mode == Mode::Window => vec!["-i".into(), "-w".into(), "-x".into()],
        Pick::Unavailable => vec!["-i".into(), "-x".into()],
        Pick::Cancelled => return None,
    };
    Some(args)
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub enum Outcome {
    Copied,
    Cancelled,
    /// Text and Agent shots: the helper reads or copies this file.
    Saved(PathBuf),
}

/// `$TMPDIR/bitties-shots`: no spaces, so the path pastes cleanly into a terminal.
pub fn agent_shot_dir() -> PathBuf {
    std::env::temp_dir().join("bitties-shots")
}

pub fn agent_shot_path(dir: &Path, now: SystemTime) -> PathBuf {
    let ms = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    dir.join(format!("shot-{ms}.png"))
}

/// Deletes `shot-*.png` files in `dir` last changed before `now - max_age`.
pub fn prune_agent_shots(dir: &Path, now: SystemTime, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let cutoff = now.checked_sub(max_age).unwrap_or(SystemTime::UNIX_EPOCH);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("shot-") && name.ends_with(".png")) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified < cutoff);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn target_path(mode: Mode) -> Result<PathBuf, String> {
    if mode == Mode::Agent {
        let dir = agent_shot_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("could not create {}: {err}", dir.display()))?;
        let now = SystemTime::now();
        prune_agent_shots(&dir, now, AGENT_SHOT_MAX_AGE);
        return Ok(agent_shot_path(&dir, now));
    }
    let name = if mode == Mode::Text {
        "bitties-text"
    } else {
        "bitties-shot"
    };
    Ok(std::env::temp_dir().join(format!("{name}-{}.png", std::process::id())))
}

/// Lets the user pick an area or a window, then puts the image on the clipboard.
/// Text and Agent shots are left on disk for the helper. `on_open` runs as the picker opens;
/// `pick` sends the helper its `pick` command and waits for the answer.
#[cfg(target_os = "macos")]
pub fn capture_to_clipboard(
    mode: Mode,
    on_open: impl FnOnce(),
    pick: impl FnOnce(&str) -> Pick,
) -> Result<Outcome, String> {
    use std::process::Command;

    // Capture to a file first: a missing file is the only reliable "cancelled" signal.
    let path = target_path(mode)?;
    let _ = std::fs::remove_file(&path);

    on_open();
    let Some(args) = capture_args(mode, pick(pick_command(mode))) else {
        return Ok(Outcome::Cancelled);
    };
    Command::new("/usr/sbin/screencapture")
        .args(args)
        .arg(&path)
        .status()
        .map_err(|err| format!("screencapture failed: {err}"))?;

    if !path.exists() {
        return Ok(Outcome::Cancelled);
    }
    if matches!(mode, Mode::Text | Mode::Agent) {
        return Ok(Outcome::Saved(path));
    }

    let copied = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "set the clipboard to (read (POSIX file (item 1 of argv)) as «class PNGf»)",
            "-e",
            "end run",
        ])
        .arg(&path)
        .output();
    let _ = std::fs::remove_file(&path);

    let output = copied.map_err(|err| format!("could not start osascript: {err}"))?;
    if output.status.success() {
        Ok(Outcome::Copied)
    } else {
        Err(format!(
            "could not copy screenshot to clipboard: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Windows: Bitties' own picker over a frozen screen (`src/win/select.rs`); same outcomes as macOS.
#[cfg(windows)]
pub fn capture_to_clipboard(
    mode: Mode,
    on_open: impl FnOnce(),
    _pick: impl FnOnce(&str) -> Pick,
) -> Result<Outcome, String> {
    let save_to = if matches!(mode, Mode::Text | Mode::Agent) {
        Some(target_path(mode)?)
    } else {
        None
    };
    if !crate::win::take_screenshot(mode == Mode::Window, save_to.as_deref(), on_open)? {
        return Ok(Outcome::Cancelled);
    }
    Ok(save_to.map_or(Outcome::Copied, Outcome::Saved))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn capture_to_clipboard(
    _mode: Mode,
    _on_open: impl FnOnce(),
    _pick: impl FnOnce(&str) -> Pick,
) -> Result<Outcome, String> {
    Err("Screenshots are only supported on macOS and Windows for now.".to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        Mode, Pick, agent_shot_path, capture_args, parse_pick, pick_command, prune_agent_shots,
    };
    use std::time::{Duration, SystemTime};

    #[test]
    fn picks_become_silent_screencapture_arguments() {
        let area = Pick::Area {
            x: -1440,
            y: 25,
            width: 300,
            height: 200,
        };
        assert_eq!(
            capture_args(Mode::Area, area).unwrap(),
            ["-x", "-R", "-1440,25,300,200"]
        );
        assert_eq!(
            capture_args(Mode::Text, Pick::Window(4242)).unwrap(),
            ["-x", "-l", "4242"]
        );
        assert_eq!(capture_args(Mode::Agent, Pick::Cancelled), None);
    }

    #[test]
    fn without_screen_recording_macos_picks_and_window_mode_only_picks_windows() {
        assert_eq!(
            capture_args(Mode::Area, Pick::Unavailable).unwrap(),
            ["-i", "-x"]
        );
        assert_eq!(
            capture_args(Mode::Window, Pick::Unavailable).unwrap(),
            ["-i", "-w", "-x"]
        );
        assert_eq!(
            capture_args(Mode::Text, Pick::Unavailable).unwrap(),
            ["-i", "-x"]
        );
        assert_eq!(
            capture_args(Mode::Agent, Pick::Unavailable).unwrap(),
            ["-i", "-x"]
        );
    }

    #[test]
    fn parses_the_helpers_pick_answers() {
        assert_eq!(
            parse_pick("picked", "area 10 -20 300 200"),
            Some(Pick::Area {
                x: 10,
                y: -20,
                width: 300,
                height: 200
            })
        );
        assert_eq!(parse_pick("picked", "window 77"), Some(Pick::Window(77)));
        assert_eq!(parse_pick("pick-cancelled", ""), Some(Pick::Cancelled));
        assert_eq!(parse_pick("pick-unavailable", ""), Some(Pick::Unavailable));
        assert_eq!(parse_pick("recording", ""), None);
    }

    #[test]
    fn garbled_picks_cancel_rather_than_capture() {
        for text in [
            "",
            "area 1 2 3",
            "area 1 2 0 4",
            "area 1 2 x 4",
            "window",
            "window -1",
            "window 7 8",
            "screen 1",
        ] {
            assert_eq!(parse_pick("picked", text), Some(Pick::Cancelled), "{text}");
        }
    }

    #[test]
    fn each_mode_opens_its_own_picker() {
        assert_eq!(pick_command(Mode::Area), "pick area");
        assert_eq!(pick_command(Mode::Window), "pick window");
        assert_eq!(pick_command(Mode::Text), "pick text");
        assert_eq!(pick_command(Mode::Agent), "pick agent");
    }

    #[test]
    fn agent_shots_are_named_by_time_without_spaces() {
        let dir = std::path::Path::new("/tmp/bitties-shots");
        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
        let path = agent_shot_path(dir, at);
        assert_eq!(
            path.to_str(),
            Some("/tmp/bitties-shots/shot-1700000000123.png")
        );
        assert!(!path.to_string_lossy().contains(' '));
    }

    #[test]
    fn pruning_only_removes_old_agent_shots() {
        let dir = std::env::temp_dir().join(format!("bitties-prune-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = dir.join("shot-1.png");
        let other = dir.join("notes.txt");
        std::fs::write(&shot, b"png").unwrap();
        std::fs::write(&other, b"keep").unwrap();
        let now = SystemTime::now();
        prune_agent_shots(&dir, now, Duration::from_secs(3600));
        assert!(shot.exists(), "fresh shots stay");
        prune_agent_shots(
            &dir,
            now + Duration::from_secs(7200),
            Duration::from_secs(3600),
        );
        assert!(!shot.exists(), "old shots go");
        assert!(other.exists(), "other files are never touched");
        let _ = std::fs::remove_dir_all(dir);
    }
}
