use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, mpsc};
use std::time::{Duration, SystemTime};

// How often a timed session checks the clock and the agent mode checks for busy agents.
const CHECK_EVERY: Duration = Duration::from_mins(1);

/// How long Keep awake lasts once it's switched on; saved in prefs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub enum KeepAwakeMode {
    #[default]
    #[serde(rename = "always")]
    Always,
    #[serde(rename = "30m")]
    HalfHour,
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "2h")]
    TwoHours,
    /// Only while a Claude Code or Codex session is busy; the display may sleep.
    #[serde(rename = "agents")]
    Agents,
}

impl KeepAwakeMode {
    pub const ALL: [KeepAwakeMode; 5] = [
        KeepAwakeMode::Always,
        KeepAwakeMode::HalfHour,
        KeepAwakeMode::Hour,
        KeepAwakeMode::TwoHours,
        KeepAwakeMode::Agents,
    ];

    pub fn id(self) -> &'static str {
        match self {
            KeepAwakeMode::Always => "always",
            KeepAwakeMode::HalfHour => "30m",
            KeepAwakeMode::Hour => "1h",
            KeepAwakeMode::TwoHours => "2h",
            KeepAwakeMode::Agents => "agents",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == id)
    }

    fn length(self) -> Option<Duration> {
        match self {
            KeepAwakeMode::HalfHour => Some(Duration::from_mins(30)),
            KeepAwakeMode::Hour => Some(Duration::from_hours(1)),
            KeepAwakeMode::TwoHours => Some(Duration::from_hours(2)),
            KeepAwakeMode::Always | KeepAwakeMode::Agents => None,
        }
    }

    /// When a session started at `now` turns itself off; `None` runs until switched off.
    pub fn deadline(self, now: SystemTime) -> Option<SystemTime> {
        self.length().map(|length| now + length)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    ShareSafe,
    KeepAwake,
    DarkMode,
    HideDesktopIcons,
    ShowHiddenFiles,
    AutoHideDock,
}

impl Toggle {
    pub const ALL: [Toggle; 6] = [
        Toggle::ShareSafe,
        Toggle::KeepAwake,
        Toggle::DarkMode,
        Toggle::HideDesktopIcons,
        Toggle::ShowHiddenFiles,
        Toggle::AutoHideDock,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Toggle::ShareSafe => "share-safe",
            Toggle::KeepAwake => "keep-awake",
            Toggle::DarkMode => "dark-mode",
            Toggle::HideDesktopIcons => "hide-desktop-icons",
            Toggle::ShowHiddenFiles => "show-hidden-files",
            Toggle::AutoHideDock => "auto-hide-dock",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|toggle| toggle.id() == id)
    }
}

#[cfg(not(windows))]
use mac::Hold;
#[cfg(not(windows))]
pub use mac::{is_on, set, sleep_display};
#[cfg(windows)]
use windows_impl::Hold;
#[cfg(windows)]
pub use windows_impl::{is_on, set, sleep_display};

// Wakes the watcher early when Keep awake is switched off or changes mode.
#[derive(Default)]
struct Stop {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl Stop {
    fn stop(&self) {
        *self.stopped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.wake.notify_all();
    }

    // True once stopped; otherwise waits up to `limit`.
    fn wait(&self, limit: Duration) -> bool {
        let guard = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) = self
            .wake
            .wait_timeout_while(guard, limit, |stopped| !*stopped)
            .unwrap_or_else(PoisonError::into_inner);
        *guard
    }
}

struct Session {
    id: u64,
    until: Option<SystemTime>,
    stop: Arc<Stop>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static MODE: Mutex<KeepAwakeMode> = Mutex::new(KeepAwakeMode::Always);
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
static ON_END: OnceLock<fn()> = OnceLock::new();

fn session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Called when a timed session turns Keep awake off by itself, so the page can follow.
pub fn on_keep_awake_end(hook: fn()) {
    let _ = ON_END.set(hook);
}

fn keep_awake_on() -> bool {
    session().is_some()
}

/// When a timed Keep awake ends, for the page's "Until 14:30".
pub fn keep_awake_until() -> Option<SystemTime> {
    session().as_ref().and_then(|session| session.until)
}

/// The mode the switch uses; a running session restarts in the new one.
pub fn set_keep_awake_mode(mode: KeepAwakeMode) -> Result<(), String> {
    *MODE.lock().unwrap_or_else(PoisonError::into_inner) = mode;
    // Share-safe holds Keep awake in Always; the new length applies when it ends.
    if keep_awake_on() && !share_safe_on() {
        set_keep_awake(true)
    } else {
        Ok(())
    }
}

pub fn stop_keep_awake() {
    let _ = set_keep_awake(false);
}

// Each switch-on starts a fresh watcher thread, which owns the wake lock (caffeinate, or the
// thread's execution state on Windows) and gives it up when stopped or out of time.
fn set_keep_awake(on: bool) -> Result<(), String> {
    let mode = *MODE.lock().unwrap_or_else(PoisonError::into_inner);
    keep_awake_in(on, mode)
}

fn keep_awake_in(on: bool, mode: KeepAwakeMode) -> Result<(), String> {
    let mut slot = session();
    if let Some(old) = slot.take() {
        old.stop.stop();
    }
    if !on {
        return Ok(());
    }
    let until = mode.deadline(SystemTime::now());
    let stop = Arc::new(Stop::default());
    let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    let (ready, started) = mpsc::channel();
    let watcher_stop = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("bitties-keep-awake".to_string())
        .spawn(move || watch(id, mode, until, &watcher_stop, &ready))
        .map_err(|err| format!("Could not keep awake: {err}"))?;
    started
        .recv()
        .unwrap_or_else(|_| Err("Keep awake stopped while starting.".to_string()))?;
    *slot = Some(Session { id, until, stop });
    Ok(())
}

// Share-safe mode turns these on for a screen share, and later off again, but only the ones
// that were off before; Keep awake runs in its "until I turn it off" mode meanwhile.
const SHARE_SAFE_ON: [Toggle; 3] = [
    Toggle::HideDesktopIcons,
    Toggle::AutoHideDock,
    Toggle::KeepAwake,
];

// What share-safe mode changed; `Some` while it's on. Not saved, so a quit puts things back.
struct ShareSafe {
    changed: Vec<Toggle>,
    // Keep awake was already on in a timed or agent mode, so it goes back to that afterwards.
    resume_awake: bool,
}

static SHARE_SAFE: Mutex<Option<ShareSafe>> = Mutex::new(None);

fn share_safe() -> std::sync::MutexGuard<'static, Option<ShareSafe>> {
    SHARE_SAFE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn share_safe_on() -> bool {
    share_safe().is_some()
}

// Turns on whichever share-safe switches are off; returns those it changed and the first error.
fn share_safe_apply(
    is_on: impl Fn(Toggle) -> Result<bool, String>,
    mut set: impl FnMut(Toggle, bool) -> Result<(), String>,
) -> (Vec<Toggle>, Option<String>) {
    let mut changed = Vec::new();
    let mut error = None;
    for toggle in SHARE_SAFE_ON {
        if is_on(toggle) == Ok(true) {
            continue;
        }
        match set(toggle, true) {
            Ok(()) => changed.push(toggle),
            Err(err) => {
                error.get_or_insert(err);
            }
        }
    }
    (changed, error)
}

// Turns the changed switches back off, newest first; returns the first error.
fn share_safe_restore(
    changed: &[Toggle],
    mut set: impl FnMut(Toggle, bool) -> Result<(), String>,
) -> Result<(), String> {
    let mut result = Ok(());
    for &toggle in changed.iter().rev() {
        if let Err(err) = set(toggle, false) {
            result = result.and(Err(err));
        }
    }
    result
}

// A timed session could end mid-share and agent mode lets the display sleep, so both give way.
fn share_safe_takes_over_awake(on: bool, mode: KeepAwakeMode) -> bool {
    on && mode != KeepAwakeMode::Always
}

fn share_safe_set(toggle: Toggle, on: bool) -> Result<(), String> {
    if toggle == Toggle::KeepAwake {
        keep_awake_in(on, KeepAwakeMode::Always)
    } else {
        set(toggle, on)
    }
}

fn set_share_safe(on: bool) -> Result<(), String> {
    let mut snapshot = share_safe();
    if on {
        if snapshot.is_some() {
            return Ok(());
        }
        let mode = *MODE.lock().unwrap_or_else(PoisonError::into_inner);
        let resume_awake = share_safe_takes_over_awake(keep_awake_on(), mode);
        let held = if resume_awake {
            keep_awake_in(true, KeepAwakeMode::Always)
        } else {
            Ok(())
        };
        let (changed, error) = share_safe_apply(is_on, share_safe_set);
        *snapshot = Some(ShareSafe {
            changed,
            resume_awake,
        });
        crate::keys::lock_now();
        crate::dictation::send("history-close");
        return held.and(error.map_or(Ok(()), Err));
    }
    let Some(ShareSafe {
        changed,
        resume_awake,
    }) = snapshot.take()
    else {
        return Ok(());
    };
    let restored = share_safe_restore(&changed, share_safe_set);
    let resumed = if resume_awake && keep_awake_on() {
        set_keep_awake(true)
    } else {
        Ok(())
    };
    restored.and(resumed)
}

/// On quit: puts back whatever share-safe mode changed.
pub fn end_share_safe() {
    if let Err(err) = set_share_safe(false) {
        eprintln!("[bitties] share-safe restore failed: {err}");
    }
}

// Sleeps until the deadline or the next agent check, whichever comes first, a minute at most.
fn next_wait(until: Option<SystemTime>, now: SystemTime) -> Duration {
    until.map_or(CHECK_EVERY, |until| {
        until
            .duration_since(now)
            .unwrap_or(Duration::ZERO)
            .min(CHECK_EVERY)
    })
}

fn watch(
    id: u64,
    mode: KeepAwakeMode,
    until: Option<SystemTime>,
    stop: &Stop,
    ready: &mpsc::Sender<Result<(), String>>,
) {
    let agents = mode == KeepAwakeMode::Agents;
    let mut hold = Hold::default();
    // Agent mode only keeps the Mac/PC itself awake; the display may still sleep.
    let first = hold.set(!agents || crate::clean::app::agents_working(), !agents);
    let failed = first.is_err();
    let _ = ready.send(first);
    if failed {
        return;
    }
    let ended = loop {
        if stop.wait(next_wait(until, SystemTime::now())) {
            break false;
        }
        if until.is_some_and(|until| SystemTime::now() >= until) {
            break true;
        }
        if agents {
            let _ = hold.set(crate::clean::app::agents_working(), false);
        }
    };
    let _ = hold.set(false, false);
    if ended {
        let mut slot = session();
        if slot.as_ref().is_some_and(|session| session.id == id) {
            *slot = None;
            drop(slot);
            if let Some(hook) = ON_END.get() {
                hook();
            }
        }
    }
}

#[cfg(not(windows))]
mod mac {
    use super::{Toggle, keep_awake_on, set_keep_awake, set_share_safe, share_safe_on};
    use std::process::{Child, Command};

    /// The `caffeinate` child that keeps the Mac awake while it's held.
    #[derive(Default)]
    pub struct Hold(Option<Child>);

    impl Hold {
        pub fn set(&mut self, on: bool, display: bool) -> Result<(), String> {
            if !on {
                if let Some(mut child) = self.0.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Ok(());
            }
            if self
                .0
                .as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
            {
                return Ok(());
            }
            // `-w` ties caffeinate to this process, so it can never outlive Bitties.
            let child = Command::new("/usr/bin/caffeinate")
                .args([
                    if display { "-di" } else { "-i" },
                    "-w",
                    &std::process::id().to_string(),
                ])
                .spawn()
                .map_err(|err| format!("Could not start caffeinate: {err}"))?;
            self.0 = Some(child);
            Ok(())
        }
    }

    pub fn is_on(toggle: Toggle) -> Result<bool, String> {
        match toggle {
            Toggle::ShareSafe => Ok(share_safe_on()),
            Toggle::KeepAwake => Ok(keep_awake_on()),
            // The key only exists while dark mode is active.
            Toggle::DarkMode => Ok(read_defaults("-g", "AppleInterfaceStyle")?
                .is_some_and(|style| style.trim().eq_ignore_ascii_case("dark"))),
            Toggle::HideDesktopIcons => {
                Ok(!defaults_bool("com.apple.finder", "CreateDesktop", true)?)
            }
            Toggle::ShowHiddenFiles => {
                defaults_bool("com.apple.finder", "AppleShowAllFiles", false)
            }
            Toggle::AutoHideDock => defaults_bool("com.apple.dock", "autohide", false),
        }
    }

    pub fn set(toggle: Toggle, on: bool) -> Result<(), String> {
        match toggle {
            Toggle::ShareSafe => set_share_safe(on),
            Toggle::KeepAwake => set_keep_awake(on),
            Toggle::DarkMode => run(
                "/usr/bin/osascript",
                &[
                    "-e",
                    &format!(
                        "tell application \"System Events\" to tell appearance preferences to set dark mode to {on}"
                    ),
                ],
            )
            .map(drop),
            Toggle::HideDesktopIcons => {
                write_defaults_bool("com.apple.finder", "CreateDesktop", !on)?;
                restart("Finder")
            }
            Toggle::ShowHiddenFiles => {
                write_defaults_bool("com.apple.finder", "AppleShowAllFiles", on)?;
                restart("Finder")
            }
            Toggle::AutoHideDock => {
                write_defaults_bool("com.apple.dock", "autohide", on)?;
                restart("Dock")
            }
        }
    }

    pub fn sleep_display() -> Result<(), String> {
        run("/usr/bin/pmset", &["displaysleepnow"]).map(drop)
    }

    fn defaults_bool(domain: &str, key: &str, default: bool) -> Result<bool, String> {
        Ok(read_defaults(domain, key)?
            .and_then(|value| parse_defaults_bool(&value))
            .unwrap_or(default))
    }

    // `None` when the key has never been set.
    fn read_defaults(domain: &str, key: &str) -> Result<Option<String>, String> {
        let output = Command::new("/usr/bin/defaults")
            .args(["read", domain, key])
            .output()
            .map_err(|err| format!("Could not run defaults: {err}"))?;
        Ok(output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
    }

    fn write_defaults_bool(domain: &str, key: &str, value: bool) -> Result<(), String> {
        let value = if value { "true" } else { "false" };
        run("/usr/bin/defaults", &["write", domain, key, "-bool", value]).map(drop)
    }

    // Finder and the Dock only pick up preference changes on relaunch; launchd restarts them.
    fn restart(app: &str) -> Result<(), String> {
        run("/usr/bin/killall", &[app]).map(drop)
    }

    fn run(program: &str, args: &[&str]) -> Result<String, String> {
        let output = Command::new(program)
            .args(args)
            .output()
            .map_err(|err| format!("Could not run {program}: {err}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        }
    }

    pub(super) fn parse_defaults_bool(value: &str) -> Option<bool> {
        match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => Some(true),
            "0" | "false" | "no" => Some(false),
            _ => None,
        }
    }
}

// Win32 calls need `unsafe`; each block says why it's sound.
#[cfg(windows)]
#[allow(
    unsafe_code,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
mod windows_impl {
    use super::{Toggle, keep_awake_on, set_keep_awake, set_share_safe, share_safe_on};

    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW,
    };
    use windows::Win32::UI::Shell::{
        ABM_GETSTATE, ABM_SETSTATE, APPBARDATA, SHAppBarMessage, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
        SHChangeNotify,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, HWND_BROADCAST, IsWindowVisible,
        PostMessageW, SC_MONITORPOWER, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COMMAND,
        WM_SETTINGCHANGE, WM_SYSCOMMAND,
    };
    use windows::core::{BOOL, PCWSTR, w};

    const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
    // Explorer's own command ids: show/hide desktop icons, refresh the desktop, refresh a window.
    const TOGGLE_DESKTOP_ICONS: usize = 0x7402;
    const REFRESH_DESKTOP: usize = 0x7103;
    const REFRESH_WINDOW: usize = 41504;
    const ABS_AUTOHIDE: isize = 0x1;
    const ABS_ALWAYSONTOP: isize = 0x2;

    /// Keep awake is tied to the thread that asks for it: the watcher thread holds it.
    #[derive(Default)]
    pub struct Hold {
        held: bool,
    }

    impl Hold {
        #[allow(clippy::unnecessary_wraps)]
        pub fn set(&mut self, on: bool, display: bool) -> Result<(), String> {
            if on == self.held {
                return Ok(());
            }
            self.held = on;
            let mut state = ES_CONTINUOUS;
            if on {
                state |= ES_SYSTEM_REQUIRED;
            }
            if on && display {
                state |= ES_DISPLAY_REQUIRED;
            }
            // SAFETY: changes only the calling thread's power request; cleared before it exits.
            unsafe {
                SetThreadExecutionState(state);
            }
            Ok(())
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_on(toggle: Toggle) -> Result<bool, String> {
        match toggle {
            Toggle::ShareSafe => Ok(share_safe_on()),
            Toggle::KeepAwake => Ok(keep_awake_on()),
            Toggle::DarkMode => Ok(read_dword(PERSONALIZE, "AppsUseLightTheme")?.unwrap_or(1) == 0),
            Toggle::HideDesktopIcons => desktop_icons_hidden(),
            // 1 shows hidden files, 2 hides them.
            Toggle::ShowHiddenFiles => Ok(read_dword(ADVANCED, "Hidden")?.unwrap_or(2) == 1),
            Toggle::AutoHideDock => Ok(taskbar_state() & ABS_AUTOHIDE != 0),
        }
    }

    pub fn set(toggle: Toggle, on: bool) -> Result<(), String> {
        match toggle {
            Toggle::ShareSafe => set_share_safe(on),
            Toggle::KeepAwake => set_keep_awake(on),
            Toggle::DarkMode => {
                let light = u32::from(!on);
                write_dword(PERSONALIZE, "AppsUseLightTheme", light)?;
                write_dword(PERSONALIZE, "SystemUsesLightTheme", light)?;
                broadcast_setting("ImmersiveColorSet");
                Ok(())
            }
            Toggle::HideDesktopIcons => {
                if desktop_icons_hidden()? != on {
                    let view = desktop_view().ok_or("Couldn't find the desktop.")?;
                    post(view, TOGGLE_DESKTOP_ICONS);
                }
                Ok(())
            }
            Toggle::ShowHiddenFiles => {
                write_dword(ADVANCED, "Hidden", if on { 1 } else { 2 })?;
                refresh_explorer();
                Ok(())
            }
            Toggle::AutoHideDock => set_taskbar_autohide(on),
        }
    }

    pub fn sleep_display() -> Result<(), String> {
        // SAFETY: broadcasting a system command; no memory is shared.
        unsafe {
            PostMessageW(
                Some(HWND_BROADCAST),
                WM_SYSCOMMAND,
                WPARAM(SC_MONITORPOWER as usize),
                LPARAM(2),
            )
        }
        .map_err(|err| format!("Couldn't sleep the display: {err}"))
    }

    fn read_dword(key: &str, value: &str) -> Result<Option<u32>, String> {
        let (key, value) = (wide(key), wide(value));
        let mut data = 0u32;
        let mut size = 4u32;
        // SAFETY: the strings are NUL-terminated and `data`/`size` describe a 4-byte buffer.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut data).cast()),
                Some(&raw mut size),
            )
        };
        match status {
            ERROR_SUCCESS => Ok(Some(data)),
            ERROR_FILE_NOT_FOUND => Ok(None),
            other => Err(format!("Couldn't read the setting (error {}).", other.0)),
        }
    }

    fn write_dword(key: &str, value: &str, data: u32) -> Result<(), String> {
        let (key, value) = (wide(key), wide(value));
        // SAFETY: as above, writing the 4 bytes of `data`.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                REG_DWORD.0,
                Some((&raw const data).cast()),
                4,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("Couldn't change the setting (error {}).", status.0))
        }
    }

    // Tells open apps to re-read a setting, without waiting on any that hang.
    fn broadcast_setting(name: &str) {
        let name = wide(name);
        // SAFETY: `name` outlives the call, which waits at most 200 ms per window.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(name.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                200,
                None,
            );
        }
    }

    fn post(hwnd: HWND, command: usize) {
        // SAFETY: posts a command message; no memory is shared.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(command), LPARAM(0));
        }
    }

    fn class_of(hwnd: HWND) -> String {
        let mut name = [0u16; 64];
        // SAFETY: the buffer's length is passed with it.
        let len = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
        String::from_utf16_lossy(&name[..len])
    }

    fn windows_of_class(class: &str) -> Vec<HWND> {
        struct Search<'a> {
            class: &'a str,
            found: Vec<HWND>,
        }
        unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: lparam is the &mut Search passed to EnumWindows below, alive for the call.
            let search = unsafe { &mut *(lparam.0 as *mut Search) };
            if class_of(hwnd) == search.class {
                search.found.push(hwnd);
            }
            BOOL(1)
        }
        let mut search = Search {
            class,
            found: Vec::new(),
        };
        // SAFETY: the callback only touches `search`, which outlives the call.
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM((&raw mut search) as isize));
        }
        search.found
    }

    // The desktop's icon view lives under Progman, or under a WorkerW once wallpapers animate.
    fn desktop_view() -> Option<HWND> {
        let child = |parent: HWND| {
            // SAFETY: plain window lookups by class name.
            unsafe { FindWindowExW(Some(parent), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }
                .ok()
        };
        // SAFETY: as above.
        let progman = unsafe { FindWindowW(w!("Progman"), PCWSTR::null()) }.ok();
        progman
            .and_then(child)
            .or_else(|| windows_of_class("WorkerW").into_iter().find_map(child))
    }

    fn desktop_icons_hidden() -> Result<bool, String> {
        let Some(view) = desktop_view() else {
            return Ok(read_dword(ADVANCED, "HideIcons")?.unwrap_or(0) == 1);
        };
        // SAFETY: as above, then a visibility query.
        let icons = unsafe { FindWindowExW(Some(view), None, w!("SysListView32"), PCWSTR::null()) };
        Ok(icons.is_ok_and(|icons| !unsafe { IsWindowVisible(icons) }.as_bool()))
    }

    fn refresh_explorer() {
        // SAFETY: a shell notification with no item pointers.
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
        if let Some(view) = desktop_view() {
            post(view, REFRESH_DESKTOP);
        }
        for window in windows_of_class("CabinetWClass") {
            post(window, REFRESH_WINDOW);
        }
    }

    fn taskbar() -> APPBARDATA {
        APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            // SAFETY: a window lookup by class name.
            hWnd: unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.unwrap_or_default(),
            ..APPBARDATA::default()
        }
    }

    fn taskbar_state() -> isize {
        let mut data = taskbar();
        // SAFETY: `data` is a sized APPBARDATA for the call.
        unsafe { SHAppBarMessage(ABM_GETSTATE, &raw mut data) as isize }
    }

    fn set_taskbar_autohide(on: bool) -> Result<(), String> {
        let mut data = taskbar();
        data.lParam = LPARAM(if on { ABS_AUTOHIDE } else { ABS_ALWAYSONTOP });
        // SAFETY: as above.
        unsafe {
            SHAppBarMessage(ABM_SETSTATE, &raw mut data);
        }
        if (taskbar_state() & ABS_AUTOHIDE != 0) == on {
            Ok(())
        } else {
            Err("Windows didn't change the taskbar setting.".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CHECK_EVERY, KeepAwakeMode, Toggle, next_wait, share_safe_apply, share_safe_restore,
        share_safe_takes_over_awake,
    };
    use std::cell::RefCell;
    use std::time::{Duration, SystemTime};

    #[test]
    fn share_safe_only_puts_back_what_it_changed() {
        // The Dock already auto-hides; icons and Keep awake are off.
        let state = RefCell::new(vec![(Toggle::AutoHideDock, true)]);
        let is_on = |toggle| Ok(state.borrow().iter().any(|&(t, on)| t == toggle && on));
        let calls = RefCell::new(Vec::new());
        let set = |toggle, on| {
            calls.borrow_mut().push((toggle, on));
            state.borrow_mut().retain(|&(t, _)| t != toggle);
            state.borrow_mut().push((toggle, on));
            Ok(())
        };
        let (changed, error) = share_safe_apply(is_on, set);
        assert_eq!(error, None);
        assert_eq!(changed, [Toggle::HideDesktopIcons, Toggle::KeepAwake]);
        calls.borrow_mut().clear();
        share_safe_restore(&changed, set).unwrap();
        assert_eq!(
            *calls.borrow(),
            [
                (Toggle::KeepAwake, false),
                (Toggle::HideDesktopIcons, false)
            ],
            "the Dock is left alone"
        );
    }

    #[test]
    fn share_safe_holds_a_running_keep_awake_in_always() {
        for mode in KeepAwakeMode::ALL {
            assert!(
                !share_safe_takes_over_awake(false, mode),
                "off stays to share-safe"
            );
            assert_eq!(
                share_safe_takes_over_awake(true, mode),
                mode != KeepAwakeMode::Always,
                "{mode:?}"
            );
        }
    }

    #[test]
    fn share_safe_keeps_going_past_a_failure() {
        let (changed, error) = share_safe_apply(
            |_| Ok(false),
            |toggle, _| {
                if toggle == Toggle::AutoHideDock {
                    Err("no Dock".to_string())
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(changed, [Toggle::HideDesktopIcons, Toggle::KeepAwake]);
        assert_eq!(error.as_deref(), Some("no Dock"));
    }

    #[test]
    fn keep_awake_modes_round_trip_and_end_on_time() {
        for mode in KeepAwakeMode::ALL {
            assert_eq!(KeepAwakeMode::from_id(mode.id()), Some(mode));
        }
        assert_eq!(KeepAwakeMode::from_id("forever"), None);
        let now = SystemTime::UNIX_EPOCH + Duration::from_hours(500_000);
        assert_eq!(KeepAwakeMode::Always.deadline(now), None);
        assert_eq!(KeepAwakeMode::Agents.deadline(now), None);
        assert_eq!(
            KeepAwakeMode::HalfHour.deadline(now),
            Some(now + Duration::from_mins(30))
        );
        assert_eq!(
            KeepAwakeMode::TwoHours.deadline(now),
            Some(now + Duration::from_hours(2))
        );
    }

    #[test]
    fn the_watcher_wakes_at_the_deadline_or_every_minute() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_hours(500_000);
        assert_eq!(next_wait(None, now), CHECK_EVERY);
        assert_eq!(
            next_wait(Some(now + Duration::from_secs(20)), now),
            Duration::from_secs(20)
        );
        assert_eq!(
            next_wait(Some(now + Duration::from_hours(1)), now),
            CHECK_EVERY
        );
        assert_eq!(
            next_wait(Some(now - Duration::from_secs(5)), now),
            Duration::ZERO,
            "a deadline already passed (the clock jumped) ends at once"
        );
    }
    #[cfg(not(windows))]
    use super::mac::parse_defaults_bool;

    #[test]
    fn toggle_ids_round_trip() {
        for toggle in Toggle::ALL {
            assert_eq!(Toggle::from_id(toggle.id()), Some(toggle));
        }
        assert_eq!(Toggle::from_id("nope"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn parses_defaults_booleans() {
        assert_eq!(parse_defaults_bool("1\n"), Some(true));
        assert_eq!(parse_defaults_bool("YES"), Some(true));
        assert_eq!(parse_defaults_bool("0\n"), Some(false));
        assert_eq!(parse_defaults_bool("false"), Some(false));
        assert_eq!(parse_defaults_bool("Dark"), None);
    }
}
