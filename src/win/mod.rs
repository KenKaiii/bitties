//! Windows stand-in for the Swift dictation helper: the same one-line commands and JSON-shaped
//! events, handled in process. One "helper" thread owns the keyboard hook, the clipboard
//! listener and the overlays by the cursor; slow work runs on short-lived worker threads.
// Win32 and WinRT calls need `unsafe`; each block says why it's sound.
#![allow(unsafe_code)]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_lossless
)]

mod audio;
mod capture;
pub mod clipboard;
mod clipboard_privacy;
mod colour;
mod dictate;
mod draw;
mod history;
mod ico;
mod keyboard;
pub(super) mod manifest;
mod mixer;
mod model;
mod overlay;
mod pin;
mod recorder;
mod resample;
pub mod select;
pub mod shrink;
mod sketch;
pub mod tray;

pub use capture::take_screenshot;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};
use std::thread;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, KillTimer, MSG,
    PostMessageW, RegisterClassW, SetTimer, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WM_CLIPBOARDUPDATE, WM_TIMER, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use crate::dictation::Event;

type Emitter = Box<dyn Fn(&Event) + Send + Sync>;
type Task = Box<dyn FnOnce() + Send>;

static EMITTER: OnceLock<Emitter> = OnceLock::new();
// The helper thread's message-only window, as an integer so it can be shared.
static HELPER_HWND: AtomicUsize = AtomicUsize::new(0);
static TASKS: Mutex<VecDeque<Task>> = Mutex::new(VecDeque::new());
const WM_RUN_TASKS: u32 = WM_APP + 1;

thread_local! {
    static TIMERS: RefCell<HashMap<usize, Timer>> = RefCell::new(HashMap::new());
    static NEXT_TIMER: Cell<usize> = const { Cell::new(1) };
}

enum Timer {
    Once(Box<dyn FnOnce()>),
    Every(std::rc::Rc<dyn Fn()>),
}

/// Starts the helper thread and returns once it can take commands.
pub fn start(
    data_dir: &Path,
    on_event: impl Fn(&Event) + Send + Sync + 'static,
) -> Result<(), String> {
    if EMITTER.set(Box::new(on_event)).is_err() {
        return Err("Dictation is already running.".to_string());
    }
    let data_dir = data_dir.to_path_buf();
    let (ready, started) = mpsc::channel();
    thread::Builder::new()
        .name("bitties-helper".to_string())
        .spawn(move || run_helper(&data_dir, &ready))
        .map_err(|err| format!("Could not start dictation: {err}"))?;
    started
        .recv()
        .map_err(|_| "Dictation stopped while starting.".to_string())?
}

/// Runs one command line from the main process, as the Swift helper reads them on stdin.
pub fn send(line: &str) {
    if let Some(command) = parse(line) {
        on_helper(move || run(command));
    }
}

pub fn stop() {
    on_helper(dictate::shutdown);
    // Bitties may exit before the helper gets to it; the speakers mustn't stay muted.
    audio::restore_output();
    mixer::reset();
}

fn run_helper(data_dir: &Path, ready: &mpsc::Sender<Result<(), String>>) {
    init_thread(true);
    let hwnd = match create_message_window() {
        Ok(hwnd) => hwnd,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    HELPER_HWND.store(hwnd.0 as usize, Ordering::Release);
    let _ = ready.send(Ok(()));
    dictate::prepare(data_dir);
    match keyboard::install() {
        Ok(()) => emit("ready"),
        Err(err) => emit_text("error", &err),
    }
    let mut msg = MSG::default();
    // SAFETY: a standard message loop on the thread that owns the window and the hook.
    unsafe {
        while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
}

/// Per-thread setup: physical-pixel coordinates everywhere, and COM for audio, clipboard and `WinRT`.
pub(crate) fn init_thread(single_threaded_com: bool) {
    let apartment = if single_threaded_com {
        COINIT_APARTMENTTHREADED
    } else {
        COINIT_MULTITHREADED
    };
    // SAFETY: both only change settings of the calling thread; an "already initialised" result is fine.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, apartment);
    }
}

fn create_message_window() -> Result<HWND, String> {
    // SAFETY: registers a class whose window procedure is `helper_proc` and creates one
    // message-only window with it; all pointers are to static wide strings.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|err| err.to_string())?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(helper_proc),
            hInstance: instance.into(),
            lpszClassName: w!("BittiesHelper"),
            ..WNDCLASSW::default()
        };
        RegisterClassW(&raw const class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BittiesHelper"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|err| format!("Could not start dictation: {err}"))
    }
}

unsafe extern "system" fn helper_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_RUN_TASKS => {
            loop {
                let task = TASKS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop_front();
                let Some(task) = task else { break };
                task();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            fire_timer(hwnd, wparam.0);
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE => {
            clipboard::on_update();
            LRESULT(0)
        }
        // SAFETY: default handling for everything else, with the arguments as received.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(crate) fn helper_hwnd() -> Option<HWND> {
    let raw = HELPER_HWND.load(Ordering::Acquire);
    (raw != 0).then_some(HWND(raw as *mut _))
}

/// Runs `task` on the helper thread, after whatever it's doing now.
pub(crate) fn on_helper(task: impl FnOnce() + Send + 'static) {
    let Some(hwnd) = helper_hwnd() else { return };
    TASKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(Box::new(task));
    // SAFETY: posting a message to the helper's own window; no memory is shared through it.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_RUN_TASKS, WPARAM(0), LPARAM(0));
    }
}

fn next_timer_id() -> usize {
    NEXT_TIMER.with(|next| {
        let id = next.get();
        next.set(id.checked_add(1).unwrap_or(1));
        id
    })
}

/// Runs `task` on the helper thread after `ms`; only call this on the helper thread.
pub(crate) fn after(ms: u32, task: impl FnOnce() + 'static) {
    let id = next_timer_id();
    TIMERS.with(|timers| timers.borrow_mut().insert(id, Timer::Once(Box::new(task))));
    arm(id, ms);
}

/// Runs `task` every `ms` on the helper thread until `cancel` is called with the returned id.
pub(crate) fn every(ms: u32, task: impl Fn() + 'static) -> usize {
    let id = next_timer_id();
    TIMERS.with(|timers| {
        timers
            .borrow_mut()
            .insert(id, Timer::Every(std::rc::Rc::new(task)))
    });
    arm(id, ms);
    id
}

pub(crate) fn cancel(id: usize) {
    TIMERS.with(|timers| timers.borrow_mut().remove(&id));
    if let Some(hwnd) = helper_hwnd() {
        // SAFETY: stops a timer on the helper's own window; unknown ids are ignored.
        unsafe {
            let _ = KillTimer(Some(hwnd), id);
        }
    }
}

fn arm(id: usize, ms: u32) {
    if let Some(hwnd) = helper_hwnd() {
        // SAFETY: a window timer on the helper's own window; WM_TIMER comes back to helper_proc.
        unsafe {
            SetTimer(Some(hwnd), id, ms.max(1), None);
        }
    }
}

fn fire_timer(hwnd: HWND, id: usize) {
    let repeating = TIMERS.with(|timers| match timers.borrow().get(&id) {
        Some(Timer::Every(task)) => Some(task.clone()),
        _ => None,
    });
    if let Some(task) = repeating {
        task();
        return;
    }
    // SAFETY: one-shot timers stop after their first tick.
    unsafe {
        let _ = KillTimer(Some(hwnd), id);
    }
    let task = TIMERS.with(|timers| timers.borrow_mut().remove(&id));
    if let Some(Timer::Once(task)) = task {
        task();
    }
}

pub(crate) fn emit(kind: &str) {
    send_event(kind, "", false);
}

pub(crate) fn emit_text(kind: &str, text: &str) {
    send_event(kind, text, false);
}

pub(crate) fn emit_done(text: &str, pasted: bool) {
    send_event("done", text, pasted);
}

fn send_event(kind: &str, text: &str, pasted: bool) {
    if let Some(emitter) = EMITTER.get() {
        emitter(&Event {
            kind: kind.to_string(),
            text: text.to_string(),
            pasted,
        });
    }
}

/// UTF-16 with a trailing NUL, for Win32 string arguments.
pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Debug, PartialEq)]
enum Command {
    CaptureStart,
    ShowCopied,
    Ocr(PathBuf),
    CopyShotPath(PathBuf),
    RecordToggle,
    Pref(String, bool),
    SetLink(u32, String),
    ShrinkImage(u32, crate::shrink::Plan),
    Convert(String, PathBuf, PathBuf),
    MixerList,
    MixerSet(f64, String),
    PastePlain,
    PickColour,
    Pin,
    HistoryShow,
    HistoryClose,
    Sound(audio::Sound),
    Perms,
    ModelDownload,
}

// The Swift helper's command set; `nudge-cursor` only matters to macOS's screencapture.
fn parse(line: &str) -> Option<Command> {
    let line = line.trim_end_matches(['\r', '\n']);
    Some(match line {
        "capture-start" => Command::CaptureStart,
        "show-copied" => Command::ShowCopied,
        "record-toggle" => Command::RecordToggle,
        "paste-plain" => Command::PastePlain,
        "pick-colour" => Command::PickColour,
        "pin" => Command::Pin,
        "history-show" => Command::HistoryShow,
        "history-close" => Command::HistoryClose,
        "sound open" => Command::Sound(audio::Sound::Open),
        "sound soft" => Command::Sound(audio::Sound::Soft),
        "perms" => Command::Perms,
        "model-download" => Command::ModelDownload,
        "mixer-list" => Command::MixerList,
        _ => {
            if let Some(path) = line.strip_prefix("ocr ") {
                Command::Ocr(PathBuf::from(path))
            } else if let Some(path) = line.strip_prefix("copy-shot-path ") {
                Command::CopyShotPath(PathBuf::from(path))
            } else if let Some(rest) = line.strip_prefix("pref ") {
                let (name, state) = rest.split_once(' ')?;
                Command::Pref(name.to_string(), state == "on")
            } else if let Some(args) = line.strip_prefix("mixer-set ") {
                let (level, app) = crate::mixer::parse_set(args)?;
                Command::MixerSet(level, app.to_string())
            } else if let Some(args) = line.strip_prefix("convert ") {
                let (id, input, output) = crate::convert::parse_command(args)?;
                Command::Convert(id.to_string(), input, output)
            } else if let Some(args) = line.strip_prefix("shrink-image ") {
                let (count, plan) = crate::shrink::parse_command(args)?;
                Command::ShrinkImage(u32::try_from(count).ok()?, plan)
            } else {
                let (count, url) = line.strip_prefix("set-link ")?.split_once(' ')?;
                Command::SetLink(count.parse().ok()?, url.to_string())
            }
        }
    })
}

fn run(command: Command) {
    match command {
        Command::CaptureStart => overlay::forget_shot(),
        Command::ShowCopied => overlay::show_copied(),
        Command::Ocr(path) => capture::recognize(path),
        Command::CopyShotPath(path) => capture::copy_shot(&path),
        Command::RecordToggle => recorder::toggle(),
        Command::Pref(name, on) => match name.as_str() {
            "gif-clips" => recorder::set_gif(on),
            "clean-links" => clipboard::watch_links(on),
            "shrink-images" => shrink::set_enabled(on),
            "clipboard-history" => history::set_enabled(on),
            "tidy-dictation" => dictate::set_tidy(on),
            _ => {}
        },
        Command::SetLink(count, link) => clipboard::replace_link(count, &link),
        Command::ShrinkImage(count, plan) => shrink::apply(count, plan),
        Command::Convert(id, input, output) => shrink::convert(&id, input, output),
        Command::MixerList => mixer::list(),
        Command::MixerSet(level, app) => mixer::set(&app, level),
        Command::PastePlain => clipboard::paste_plain(),
        Command::PickColour => colour::pick(),
        Command::Pin => pin::show(),
        Command::HistoryShow => history::show(),
        Command::HistoryClose => history::close_popup(),
        Command::Sound(sound) => audio::play(sound),
        Command::Perms => emit_text("perms", &perms_json()),
        Command::ModelDownload => dictate::download(),
    }
}

// Setup's rows: Windows has no microphone prompt for desktop apps, and the speech model is a download.
fn perms_json() -> String {
    let mic = if audio::mic_allowed() {
        "allowed"
    } else {
        "denied"
    };
    serde_json::json!({ "mic": mic, "speech": dictate::speech_state() }).to_string()
}

#[cfg(test)]
mod tests {
    use super::{Command, audio::Sound, parse};
    use std::path::PathBuf;

    #[test]
    fn reads_the_swift_helpers_commands() {
        assert_eq!(parse("record-toggle"), Some(Command::RecordToggle));
        assert_eq!(
            parse(r"ocr C:\Temp\bitties-text-1.png"),
            Some(Command::Ocr(PathBuf::from(r"C:\Temp\bitties-text-1.png")))
        );
        assert_eq!(
            parse("pref gif-clips on"),
            Some(Command::Pref("gif-clips".to_string(), true))
        );
        assert_eq!(
            parse("pref clean-links off"),
            Some(Command::Pref("clean-links".to_string(), false))
        );
        assert_eq!(
            parse("set-link 42 https://a.example/x?y=1 2"),
            Some(Command::SetLink(
                42,
                "https://a.example/x?y=1 2".to_string()
            ))
        );
        assert_eq!(parse("set-link nope https://a"), None);
        assert_eq!(
            parse("shrink-image 9 1920 1080 jpeg"),
            Some(Command::ShrinkImage(
                9,
                crate::shrink::Plan {
                    width: 1920,
                    height: 1080,
                    format: crate::shrink::Format::Jpeg
                }
            ))
        );
        assert_eq!(parse("shrink-image 9 1920 1080 webp"), None);
        assert_eq!(parse("mixer-list"), Some(Command::MixerList));
        assert_eq!(
            parse("mixer-set 0.40 Some App.exe"),
            Some(Command::MixerSet(0.4, "Some App.exe".to_string()))
        );
        assert_eq!(
            parse("convert png C:\\My Shots\\a.jpg\tC:\\My Shots\\a.png"),
            Some(Command::Convert(
                "png".to_string(),
                PathBuf::from(r"C:\My Shots\a.jpg"),
                PathBuf::from(r"C:\My Shots\a.png")
            ))
        );
        assert_eq!(parse("sound soft"), Some(Command::Sound(Sound::Soft)));
        assert_eq!(parse("perms"), Some(Command::Perms));
        assert_eq!(parse("pin"), Some(Command::Pin));
        assert_eq!(parse("history-show"), Some(Command::HistoryShow));
        assert_eq!(
            parse("pref clipboard-history on"),
            Some(Command::Pref("clipboard-history".to_string(), true))
        );
        assert_eq!(parse("model-download"), Some(Command::ModelDownload));
        assert_eq!(parse("nudge-cursor"), None);
        assert_eq!(parse("garbage"), None);
    }
}
