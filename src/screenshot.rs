use std::path::{Path, PathBuf};
#[cfg(any(windows, test))]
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

// Only the generated filename is space-free; the temporary directory may contain spaces.
pub fn agent_shot_dir() -> PathBuf {
    std::env::temp_dir().join("bitties-shots")
}

pub fn capture_path(dir: &Path, prefix: &str, ext: &str) -> Result<PathBuf, String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex = format!("{:032X}", u128::from_be_bytes(bytes));
    let id = format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );
    Ok(dir.join(format!("{prefix}-{id}.{ext}")))
}

fn plain(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

pub fn media_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && plain(&m)) {
        return Err("Can't use this capture folder.".into());
    }
    Ok(())
}

// NTFS removes this stream with the file. No stream support means no automatic pruning.
#[cfg(any(windows, test))]
fn receipt(path: &Path) -> Option<(PathBuf, String)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || !plain(&meta) {
        return None;
    }
    let (volume, id) = crate::clean::deepclean::identity(path)?;
    let name = path.file_name()?.to_str()?;
    let stream = path.with_file_name(format!("{name}:BittiesCapture"));
    Some((stream, format!("{name}:{volume}:{id}:{}", meta.len())))
}

#[cfg(any(windows, test))]
fn capture_digest(path: &Path) -> Option<String> {
    crate::win::manifest::sha256_hex(std::fs::File::open(path).ok()?).ok()
}

#[cfg(any(windows, test))]
pub fn mark_capture(path: &Path) {
    use std::io::Write;
    if let Some((stream, value)) = receipt(path)
        && let Some(digest) = capture_digest(path)
        && let Ok(mut file) = std::fs::File::create_new(stream)
    {
        let _ = write!(file, "{value}:{digest}");
    }
}

#[cfg(any(windows, test))]
pub fn prune_captures(dir: &Path, now: SystemTime, clips: bool) {
    use std::io::Read;
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && plain(&m)) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        let valid = if clips {
            stem.starts_with("clip-") && matches!(ext, "mp4" | "gif")
        } else {
            stem.starts_with("shot-") && ext == "png"
        };
        if !valid
            || stem.len() != 41
            || !entry.metadata().and_then(|m| m.modified()).is_ok_and(|at| {
                now.duration_since(at)
                    .is_ok_and(|age| age > Duration::from_hours(24))
            })
        {
            continue;
        }
        let Some((stream, value)) = receipt(&path) else {
            continue;
        };
        let mut actual = String::new();
        if std::fs::File::open(&stream)
            .and_then(|f| f.take(256).read_to_string(&mut actual))
            .is_ok()
            && let Some((owner, digest)) = actual.rsplit_once(':')
            && owner == value
            && capture_digest(&path).as_deref() == Some(digest)
            && receipt(&path) == Some((stream, value))
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn target_path(mode: Mode) -> Result<PathBuf, String> {
    if mode == Mode::Agent {
        let dir = agent_shot_dir();
        media_dir(&dir)?;
        #[cfg(windows)]
        prune_captures(&dir, SystemTime::now(), false);
        return capture_path(&dir, "shot", "png");
    }
    let name = if mode == Mode::Text {
        "bitties-text"
    } else {
        "bitties-shot"
    };
    capture_path(&std::env::temp_dir(), name, "png")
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
    if mode == Mode::Agent
        && let Some(path) = &save_to
    {
        mark_capture(path);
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
        Mode, Pick, capture_args, capture_path, mark_capture, media_dir, parse_pick, pick_command,
        prune_captures,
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
    fn agent_shots_are_unique_without_spaces() {
        let dir = std::path::Path::new("/tmp/bitties-shots");
        let path = capture_path(dir, "shot", "png").unwrap();
        assert_ne!(path, capture_path(dir, "shot", "png").unwrap());
        assert!(
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("shot-")
        );
        assert_eq!(path.extension().unwrap(), "png");
        assert!(!path.to_string_lossy().contains(' '));
    }

    #[test]
    fn pruning_only_removes_old_owned_media() {
        let dir = capture_path(&std::env::temp_dir(), "prune", "test").unwrap();
        std::fs::create_dir(&dir).unwrap();
        media_dir(&dir).unwrap();
        for (prefix, ext) in [("shot", "png"), ("clip", "mp4"), ("clip", "gif")] {
            let next = || capture_path(&dir, prefix, ext).unwrap();
            let (owned, other, changed, edited, folder) = (next(), next(), next(), next(), next());
            for path in [&owned, &other, &changed, &edited] {
                std::fs::write(path, b"media").unwrap();
            }
            mark_capture(&owned);
            mark_capture(&changed);
            mark_capture(&edited);
            std::fs::write(&edited, b"edits").unwrap();
            std::fs::write(&changed, b"changed").unwrap();
            std::fs::create_dir(&folder).unwrap();
            let sentinel = folder.join("notes.txt");
            std::fs::write(&sentinel, b"keep").unwrap();
            let now = SystemTime::now();
            let clips = prefix == "clip";
            prune_captures(&dir, now, clips);
            assert!(owned.exists());
            prune_captures(&dir, now + Duration::from_hours(25), clips);
            assert!(!owned.exists());
            assert_eq!(std::fs::read(&edited).unwrap(), b"edits");
            assert!(other.exists() && changed.exists() && sentinel.exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
