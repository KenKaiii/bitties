#[cfg(not(windows))]
use std::io::Write;
use std::io::{BufRead, BufReader};
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::{Child, ChildStdin};
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread;

#[derive(Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: String,
    pub text: String,
    pub pasted: bool,
}

// Held only to keep the helper's stdin open; dropping it tells the helper to exit.
#[cfg_attr(windows, allow(dead_code))]
static HELPER_STDIN: Mutex<Option<ChildStdin>> = Mutex::new(None);

#[cfg(target_os = "macos")]
const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dictation-helper"));

/// Starts the fn-key dictation helper and forwards its events until it exits.
#[cfg(target_os = "macos")]
pub fn start(data_dir: &Path, on_event: impl Fn(&Event) + Send + 'static) -> Result<(), String> {
    let helper = install_helper(data_dir)?;
    let child = Command::new(&helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Could not start dictation: {err}"))?;
    forward_events(child, on_event);
    Ok(())
}

/// Windows runs the helper in process (`src/win`), with the same commands and events.
#[cfg(windows)]
pub fn start(
    data_dir: &Path,
    on_event: impl Fn(&Event) + Send + Sync + 'static,
) -> Result<(), String> {
    crate::win::start(data_dir, on_event)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn start(_data_dir: &Path, _on_event: impl Fn(&Event) + Send + 'static) -> Result<(), String> {
    Err("Dictation is only supported on macOS and Windows for now.".to_string())
}

#[cfg(windows)]
pub fn send(command: &str) {
    crate::win::send(command);
}

/// Like `send`, but says whether the helper took it.
#[cfg(windows)]
pub fn try_send(command: &str) -> bool {
    send(command);
    true
}

#[cfg(windows)]
pub fn stop() {
    crate::win::stop();
}

/// Sends a one-line command to the helper; ignored if it isn't running.
#[cfg(not(windows))]
pub fn send(command: &str) {
    let _ = try_send(command);
}

/// Like `send`, but false when the helper isn't running or its stdin is gone.
#[cfg(not(windows))]
pub fn try_send(command: &str) -> bool {
    HELPER_STDIN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .is_some_and(|stdin| {
            writeln!(stdin, "{command}")
                .and_then(|()| stdin.flush())
                .is_ok()
        })
}

#[cfg(not(windows))]
pub fn stop() {
    HELPER_STDIN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn forward_events(mut child: Child, on_event: impl Fn(&Event) + Send + 'static) {
    *HELPER_STDIN.lock().unwrap_or_else(PoisonError::into_inner) = child.stdin.take();
    let stdout = child.stdout.take();
    thread::spawn(move || {
        if let Some(stdout) = stdout {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(event) = parse_event(&line) {
                    on_event(&event);
                }
            }
        }
        let status = child.wait();
        // A closed stdin means Bitties asked it to quit; anything else is a crash.
        if HELPER_STDIN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
        {
            on_event(&Event {
                kind: "error".to_string(),
                text: format!(
                    "Dictation stopped ({status:?}). Open Bitties itself, not from a terminal."
                ),
                pasted: false,
            });
        }
    });
}

// Writes the embedded helper only when it changed; rename keeps a running copy intact.
#[cfg(target_os = "macos")]
fn install_helper(data_dir: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;

    let path = data_dir.join("dictation-helper");
    if std::fs::read(&path).is_ok_and(|existing| existing == HELPER) {
        return Ok(path);
    }
    std::fs::create_dir_all(data_dir)
        .map_err(|err| format!("Could not create {}: {err}", data_dir.display()))?;
    let staging = data_dir.join("dictation-helper.new");
    std::fs::write(&staging, HELPER)
        .map_err(|err| format!("Could not install dictation helper: {err}"))?;
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))
        .map_err(|err| format!("Could not install dictation helper: {err}"))?;
    std::fs::rename(&staging, &path)
        .map_err(|err| format!("Could not install dictation helper: {err}"))?;
    Ok(path)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_event(line: &str) -> Option<Event> {
    let kind = electrobun::json_string_field(line, "event")?;
    let text = electrobun::json_string_field(line, "text")
        .or_else(|| electrobun::json_string_field(line, "message"))
        .unwrap_or_default();
    let pasted = electrobun::json_string_field(line, "pasted").as_deref() == Some("true");
    Some(Event { kind, text, pasted })
}

#[cfg(test)]
mod tests {
    use super::{Event, parse_event};

    #[test]
    fn parses_helper_events() {
        assert_eq!(
            parse_event(r#"{"event":"done","text":"Hello \"there\"","pasted":"true"}"#),
            Some(Event {
                kind: "done".to_string(),
                text: "Hello \"there\"".to_string(),
                pasted: true
            })
        );
        assert_eq!(
            parse_event(r#"{"message":"Allow it","event":"error"}"#),
            Some(Event {
                kind: "error".to_string(),
                text: "Allow it".to_string(),
                pasted: false
            })
        );
        assert_eq!(parse_event("garbage"), None);
    }
}
