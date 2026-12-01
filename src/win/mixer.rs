//! Windows volume mixer: per-app levels on the default speakers' audio sessions. Windows remembers
//! app volumes itself, so the ones changed here go back to full when Bitties quits.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{Interface, PWSTR};

use super::emit_text;

// Apps turned down this session, by exe name.
static CHANGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Session {
    app: String,
    name: String,
    volume: ISimpleAudioVolume,
    active: bool,
}

fn exe_path(pid: u32) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    // SAFETY: the handle is closed before returning; the buffer and its length outlive the call.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let read = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut size,
        );
        let _ = CloseHandle(process);
        read.ok()?;
    }
    Some(String::from_utf16_lossy(&buffer[..size as usize]))
}

fn sessions() -> windows::core::Result<Vec<Session>> {
    let mut found = Vec::new();
    // SAFETY: COM calls on a thread that initialised COM; every interface is owned by this function.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let manager: IAudioSessionManager2 = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)?
            .Activate(CLSCTX_ALL, None)?;
        let list = manager.GetSessionEnumerator()?;
        for index in 0..list.GetCount()? {
            let Ok(control) = list.GetSession(index) else {
                continue;
            };
            let Ok(details) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if details.IsSystemSoundsSession() == S_OK {
                continue;
            }
            let Some(path) = details
                .GetProcessId()
                .ok()
                .filter(|pid| *pid != 0)
                .and_then(exe_path)
            else {
                continue;
            };
            let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let file = Path::new(&path);
            let app = file
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let stem = file
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut letters = stem.chars();
            let name = letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default();
            let active = control
                .GetState()
                .is_ok_and(|state| state == AudioSessionStateActive);
            found.push(Session {
                app,
                name,
                volume,
                active,
            });
        }
    }
    Ok(found)
}

/// Apps playing sound now, plus any turned down this session so they can be turned back up.
pub fn list() {
    let changed = CHANGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let rows: Vec<_> = sessions()
        .unwrap_or_else(|err| {
            eprintln!("[bitties] couldn't read sound sessions: {err}");
            Vec::new()
        })
        .into_iter()
        .filter(|session| session.active || changed.contains(&session.app))
        .map(|session| {
            // SAFETY: reads the level of a live session interface.
            let level = unsafe { session.volume.GetMasterVolume() }.unwrap_or(1.0);
            serde_json::json!({ "app": session.app, "name": session.name, "level": level })
        })
        .collect();
    emit_text("mixer", &serde_json::Value::from(rows).to_string());
}

fn apply(app: &str, level: f32) -> windows::core::Result<()> {
    for session in sessions()?.into_iter().filter(|session| session.app == app) {
        // SAFETY: sets the level of a live session interface; no event context.
        unsafe { session.volume.SetMasterVolume(level, std::ptr::null())? };
    }
    Ok(())
}

pub fn set(app: &str, level: f64) {
    let level = crate::mixer::clamp(level) as f32;
    {
        let mut changed = CHANGED.lock().unwrap_or_else(PoisonError::into_inner);
        changed.retain(|seen| seen != app);
        if level < 0.995 {
            changed.push(app.to_string());
        }
    }
    if let Err(err) = apply(app, level) {
        emit_text("mixer-error", &format!("Couldn't change the volume: {err}"));
    }
}

/// Puts every app turned down this session back to full volume.
pub fn reset() {
    let changed = std::mem::take(&mut *CHANGED.lock().unwrap_or_else(PoisonError::into_inner));
    if changed.is_empty() {
        return;
    }
    super::init_thread(false);
    for app in changed {
        let _ = apply(&app, 1.0);
    }
}
