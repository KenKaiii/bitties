//! The notification-area icon with Open and Quit, so closing the window can just minimise it.
//! Electrobun's Rust SDK creates trays without a click handler and can't set their menu, so
//! this calls the same two functions in its core DLL directly.

use electrobun::StatusItemHandler;
use std::ffi::{CString, c_char};
use std::path::Path;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{s, w};

type CreateTrayFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    bool,
    u32,
    u32,
    Option<StatusItemHandler>,
) -> u32;
type SetTrayMenuFn = unsafe extern "C" fn(u32, *const c_char);

pub const OPEN: &str = "open";
pub const QUIT: &str = "quit";
const MENU: &str = r#"[
  {"label": "Open Bitties", "action": "open", "enabled": true},
  {"type": "divider"},
  {"label": "Quit Bitties", "action": "quit", "enabled": true}
]"#;
const ICON_PNG: &[u8] = include_bytes!("../../icon.iconset/icon_32x32.png");

pub fn create(data_dir: &Path, on_click: StatusItemHandler) -> Result<u32, String> {
    // Runs before anything else on first launch, so the folder may not exist yet.
    std::fs::create_dir_all(data_dir)
        .map_err(|err| format!("could not create the data folder: {err}"))?;
    let icon = data_dir.join("tray.ico");
    std::fs::write(&icon, super::ico::from_png(ICON_PNG, 32))
        .map_err(|err| format!("could not write the tray icon: {err}"))?;
    let title = CString::new("Bitties").map_err(|err| err.to_string())?;
    let image = CString::new(icon.to_string_lossy().as_bytes()).map_err(|err| err.to_string())?;
    let menu = CString::new(MENU).map_err(|err| err.to_string())?;

    // SAFETY: the SDK already loaded ElectrobunCore.dll by this name and keeps it loaded for
    // the life of the process; the two exports have exactly these C signatures in Electrobun
    // 2.0.7 (core/main.zig), and every string outlives the call that reads it (both copy).
    unsafe {
        let core = GetModuleHandleW(w!("ElectrobunCore.dll")).map_err(|err| err.to_string())?;
        let create = GetProcAddress(core, s!("createTray")).ok_or("no createTray in Electrobun")?;
        let set_menu =
            GetProcAddress(core, s!("setTrayMenu")).ok_or("no setTrayMenu in Electrobun")?;
        let create =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateTrayFn>(create);
        let set_menu =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, SetTrayMenuFn>(set_menu);
        let tray_id = create(
            title.as_ptr(),
            image.as_ptr(),
            false,
            32,
            32,
            Some(on_click),
        );
        if tray_id == 0 {
            return Err("Electrobun could not create the tray icon".to_string());
        }
        set_menu(tray_id, menu.as_ptr());
        Ok(tray_id)
    }
}
