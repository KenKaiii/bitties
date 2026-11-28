#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    KeepAwake,
    DarkMode,
    HideDesktopIcons,
    ShowHiddenFiles,
    AutoHideDock,
}

impl Toggle {
    pub const ALL: [Toggle; 5] = [
        Toggle::KeepAwake,
        Toggle::DarkMode,
        Toggle::HideDesktopIcons,
        Toggle::ShowHiddenFiles,
        Toggle::AutoHideDock,
    ];

    pub fn id(self) -> &'static str {
        match self {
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
pub use mac::{is_on, set, sleep_display, stop_keep_awake};
#[cfg(windows)]
pub use windows_impl::{is_on, set, sleep_display, stop_keep_awake};

#[cfg(not(windows))]
mod mac {
    use super::Toggle;
    use std::process::{Child, Command};
    use std::sync::{Mutex, PoisonError};

    // `caffeinate` child that keeps the Mac awake; `None` when keep-awake is off.
    static CAFFEINATE: Mutex<Option<Child>> = Mutex::new(None);

    pub fn is_on(toggle: Toggle) -> Result<bool, String> {
        match toggle {
            Toggle::KeepAwake => Ok(keep_awake_running()),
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

    pub fn stop_keep_awake() {
        let _ = set_keep_awake(false);
    }

    fn keep_awake_running() -> bool {
        let mut guard = CAFFEINATE.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => true,
            Some(_) => {
                *guard = None;
                false
            }
            None => false,
        }
    }

    fn set_keep_awake(on: bool) -> Result<(), String> {
        let mut guard = CAFFEINATE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut child) = guard.take() {
            if on && matches!(child.try_wait(), Ok(None)) {
                *guard = Some(child);
                return Ok(());
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        if on {
            // `-w` ties caffeinate to this process, so it can never outlive Bitties.
            let child = Command::new("/usr/bin/caffeinate")
                .args(["-di", "-w", &std::process::id().to_string()])
                .spawn()
                .map_err(|err| format!("Could not start caffeinate: {err}"))?;
            *guard = Some(child);
        }
        Ok(())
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
    use super::Toggle;
    use std::sync::{Mutex, PoisonError, mpsc};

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

    // Keep-awake is tied to the thread that asks for it, so one thread holds it until told to stop.
    static KEEP_AWAKE: Mutex<Option<mpsc::Sender<()>>> = Mutex::new(None);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_on(toggle: Toggle) -> Result<bool, String> {
        match toggle {
            Toggle::KeepAwake => Ok(KEEP_AWAKE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()),
            Toggle::DarkMode => Ok(read_dword(PERSONALIZE, "AppsUseLightTheme")?.unwrap_or(1) == 0),
            Toggle::HideDesktopIcons => desktop_icons_hidden(),
            // 1 shows hidden files, 2 hides them.
            Toggle::ShowHiddenFiles => Ok(read_dword(ADVANCED, "Hidden")?.unwrap_or(2) == 1),
            Toggle::AutoHideDock => Ok(taskbar_state() & ABS_AUTOHIDE != 0),
        }
    }

    pub fn set(toggle: Toggle, on: bool) -> Result<(), String> {
        match toggle {
            Toggle::KeepAwake => {
                set_keep_awake(on);
                Ok(())
            }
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

    pub fn stop_keep_awake() {
        set_keep_awake(false);
    }

    fn set_keep_awake(on: bool) {
        let mut slot = KEEP_AWAKE.lock().unwrap_or_else(PoisonError::into_inner);
        if on == slot.is_some() {
            return;
        }
        if !on {
            // Dropping the sender wakes the thread, which lets the PC sleep again and exits.
            slot.take();
            return;
        }
        let (stop, stopped) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            // SAFETY: changes only this thread's power request; cleared before it exits.
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            }
            let _ = stopped.recv();
            // SAFETY: as above.
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        });
        *slot = Some(stop);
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
    use super::Toggle;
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
