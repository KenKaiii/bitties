//! "Remember what I copy": the last 50 copies, in memory only, recorded from the clipboard
//! listener, and the Ctrl+Alt+Shift+H popup (a search box over a list) that pastes them.

use std::cell::RefCell;
use std::collections::VecDeque;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, CreateFontW, DEFAULT_CHARSET,
    DeleteObject, FF_DONTCARE, FW_NORMAL, GetSysColorBrush, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EN_CHANGE, ES_AUTOHSCROLL, GetForegroundWindow,
    GetWindowThreadProcessId, HMENU, LB_ADDSTRING, LB_GETCOUNT, LB_GETCURSEL, LB_RESETCONTENT,
    LB_SETCURSEL, LBN_DBLCLK, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, RegisterClassW, SW_SHOW,
    SendMessageW, SetForegroundWindow, ShowWindow, WA_INACTIVE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR,
    WM_COMMAND, WM_KEYDOWN, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CHILD, WS_EX_CLIENTEDGE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use super::audio::{self, Sound};
use super::{clipboard, emit, overlay, wide};

const MAX_ITEMS: usize = 50;
const MAX_TEXT: usize = 256 * 1024;
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const EDIT_ID: usize = 1;
const LIST_ID: usize = 2;
const EM_SETCUEBANNER: u32 = 0x1501;

pub struct Item {
    pub text: Option<String>,
    /// A packed DIB, as the clipboard holds it.
    pub dib: Option<Vec<u8>>,
    pub sequence: u32,
}

impl Item {
    fn same(&self, other: &Item) -> bool {
        self.text == other.text && self.dib == other.dib
    }

    fn label(&self) -> String {
        if let Some(text) = &self.text {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            return if flat.chars().count() > 100 {
                format!("{}…", flat.chars().take(99).collect::<String>())
            } else {
                flat
            };
        }
        match self.dib.as_deref().and_then(dib_size) {
            Some((width, height)) => format!("Image {width} × {height}"),
            None => "Image".to_string(),
        }
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self
                .text
                .as_ref()
                .is_some_and(|text| text.to_lowercase().contains(&query))
            || (self.dib.is_some() && "image".starts_with(&query))
    }
}

fn dib_size(dib: &[u8]) -> Option<(i32, i32)> {
    let width = i32::from_le_bytes(dib.get(4..8)?.try_into().ok()?);
    let height = i32::from_le_bytes(dib.get(8..12)?.try_into().ok()?);
    Some((width, height.checked_abs()?))
}

/// Newest first; copying the same thing again moves it up; old images go first past 20 MB.
fn push(items: &mut VecDeque<Item>, item: Item) {
    items.retain(|existing| !existing.same(&item));
    items.push_front(item);
    items.truncate(MAX_ITEMS);
    let mut image_bytes = 0;
    items.retain(|entry| {
        let Some(dib) = &entry.dib else { return true };
        image_bytes += dib.len();
        image_bytes <= MAX_IMAGE_BYTES
    });
}

// What's worth keeping from a copy: text within 256 KB and a picture within 20 MB.
fn keepable(text: Option<String>, dib: Option<Vec<u8>>, sequence: u32) -> Option<Item> {
    let text = text.filter(|text| text.len() <= MAX_TEXT && !text.trim().is_empty());
    let dib = dib.filter(|dib| dib.len() <= MAX_IMAGE_BYTES);
    (text.is_some() || dib.is_some()).then_some(Item {
        text,
        dib,
        sequence,
    })
}

struct Popup {
    hwnd: HWND,
    edit: HWND,
    list: HWND,
    previous: HWND,
    font: HFONT,
    // Indexes into ITEMS of the rows shown.
    shown: Vec<usize>,
}

thread_local! {
    static ITEMS: RefCell<VecDeque<Item>> = const { RefCell::new(VecDeque::new()) };
    static ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static POPUP: RefCell<Option<Popup>> = const { RefCell::new(None) };
}

/// `pref clipboard-history on|off`; turning it off forgets everything.
pub fn set_enabled(on: bool) {
    ENABLED.with(|enabled| enabled.set(on));
    clipboard::watch_history(on);
    if !on {
        ITEMS.with(|items| items.borrow_mut().clear());
        close(false);
    }
}

/// From the clipboard listener, for a copy that isn't concealed or one of Bitties' own swaps.
pub fn record(sequence: u32) {
    if !ENABLED.with(std::cell::Cell::get) {
        return;
    }
    let Some((text, dib)) = clipboard::text_and_picture() else {
        return;
    };
    if let Some(item) = keepable(text, dib, sequence) {
        ITEMS.with(|items| push(&mut items.borrow_mut(), item));
    }
}

/// The link cleaner replaced this copy; the cleaned link is recorded instead.
pub fn forget(sequence: u32) {
    ITEMS.with(|items| items.borrow_mut().retain(|item| item.sequence != sequence));
}

fn register_class() {
    thread_local!(static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if REGISTERED.with(std::cell::Cell::get) {
        return;
    }
    // SAFETY: registers the popup class once per thread; the name is a static wide string.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(popup_proc),
            hInstance: instance.into(),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: w!("BittiesHistory"),
            ..WNDCLASSW::default()
        };
        RegisterClassW(&raw const class);
    }
    REGISTERED.with(|done| done.set(true));
}

fn ui_font(size: i32) -> HFONT {
    // SAFETY: creates a GDI font, deleted when the popup closes.
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            FF_DONTCARE.0 as u32,
            w!("Segoe UI"),
        )
    }
}

struct Layout {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    pad: i32,
    edit_height: i32,
}

// The popup window and its search box and list; `None` if Windows refused any of them.
fn create(layout: &Layout) -> Option<(HWND, HWND, HWND)> {
    let Layout {
        x,
        y,
        width,
        height,
        pad,
        edit_height,
    } = *layout;
    // SAFETY: a top-most popup and its two standard child controls, all on this (helper) thread.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("BittiesHistory"),
            w!("Clipboard history"),
            WS_POPUP | WS_BORDER,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        let child = |class: PCWSTR, style: u32, id: usize, top: i32, tall: i32| {
            CreateWindowExW(
                WS_EX_CLIENTEDGE,
                class,
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                pad,
                top,
                width - pad * 2,
                tall,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                Some(instance.into()),
                None,
            )
        };
        let edit = child(w!("EDIT"), ES_AUTOHSCROLL as u32, EDIT_ID, pad, edit_height);
        let list_top = pad * 2 + edit_height;
        let list = child(
            w!("LISTBOX"),
            (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32 | WS_VSCROLL.0,
            LIST_ID,
            list_top,
            height - list_top - pad,
        );
        if let (Ok(edit), Ok(list)) = (edit, list) {
            Some((hwnd, edit, list))
        } else {
            let _ = DestroyWindow(hwnd);
            None
        }
    }
}

/// Ctrl+Alt+Shift+H: opens the popup by the cursor, with the newest copy selected.
pub fn show() {
    close(false);
    register_class();
    let mouse = overlay::cursor();
    let scale = overlay::scale_at(mouse);
    let area = overlay::work_area(mouse);
    let (width, height) = ((380.0 * scale) as i32, (420.0 * scale) as i32);
    let gap = (14.0 * scale) as i32;
    let layout = Layout {
        x: (mouse.x + gap).clamp(area.left, (area.right - width).max(area.left)),
        y: (mouse.y + gap).clamp(area.top, (area.bottom - height).max(area.top)),
        width,
        height,
        pad: (10.0 * scale) as i32,
        edit_height: (28.0 * scale) as i32,
    };
    // SAFETY: reads which window is in front, to hand the keyboard back to it later.
    let previous = unsafe { GetForegroundWindow() };
    let Some((hwnd, edit, list)) = create(&layout) else {
        return;
    };
    let font = ui_font((15.0 * scale) as i32);
    let cue = wide("Search what you copied");
    // SAFETY: messages to the controls just created; `cue` outlives the call that copies it.
    unsafe {
        for control in [edit, list] {
            SendMessageW(
                control,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        SendMessageW(
            edit,
            EM_SETCUEBANNER,
            Some(WPARAM(1)),
            Some(LPARAM(cue.as_ptr() as isize)),
        );
        let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);
    }
    POPUP.with(|popup| {
        *popup.borrow_mut() = Some(Popup {
            hwnd,
            edit,
            list,
            previous,
            font,
            shown: Vec::new(),
        });
    });
    refill("");
    bring_to_front(hwnd);
    // SAFETY: focuses the search box of the popup now in front.
    unsafe {
        let _ = SetFocus(Some(edit));
    }
    audio::play(Sound::Open);
}

// Windows only lets the foreground app hand over focus, so join its input queue for the switch.
fn bring_to_front(hwnd: HWND) {
    // SAFETY: plain window and thread calls; the input queues are detached again straight away.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let front = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(front, None);
        let ours = GetCurrentThreadId();
        let joined =
            theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        if joined {
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }
}

fn refill(query: &str) {
    let enabled = ENABLED.with(std::cell::Cell::get);
    let (shown, labels): (Vec<usize>, Vec<String>) = ITEMS.with(|items| {
        items
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, item)| item.matches(query))
            .map(|(index, item)| (index, item.label()))
            .unzip()
    });
    let note = if !enabled {
        Some("Turn on \"Remember what I copy\" in Bitties › Utilities.")
    } else if labels.is_empty() && query.trim().is_empty() {
        Some("Nothing copied yet.")
    } else if labels.is_empty() {
        Some("No copies match.")
    } else {
        None
    };
    let Some(list) = POPUP.with(|popup| {
        let mut popup = popup.borrow_mut();
        let popup = popup.as_mut()?;
        popup.shown = shown;
        Some(popup.list)
    }) else {
        return;
    };
    // SAFETY: list box messages; each string outlives the call that copies it.
    unsafe {
        SendMessageW(list, LB_RESETCONTENT, None, None);
        for label in labels.iter().map(String::as_str).chain(note) {
            let text = wide(label);
            SendMessageW(
                list,
                LB_ADDSTRING,
                None,
                Some(LPARAM(text.as_ptr() as isize)),
            );
        }
        if note.is_none() {
            SendMessageW(list, LB_SETCURSEL, Some(WPARAM(0)), None);
        }
    }
}

fn query(edit: HWND) -> String {
    let mut buffer = [0u16; 512];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(edit, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

fn move_selection(step: i32) {
    let Some(list) = POPUP.with(|popup| {
        let popup = popup.borrow();
        popup
            .as_ref()
            .filter(|popup| !popup.shown.is_empty())
            .map(|popup| popup.list)
    }) else {
        return;
    };
    // SAFETY: list box messages with plain integer arguments.
    unsafe {
        let count = SendMessageW(list, LB_GETCOUNT, None, None).0 as i32;
        let current = SendMessageW(list, LB_GETCURSEL, None, None).0 as i32;
        let next = (current + step).clamp(0, (count - 1).max(0));
        SendMessageW(list, LB_SETCURSEL, Some(WPARAM(next as usize)), None);
    }
}

/// `history-close` (share-safe mode): closes the popup if it's open.
pub fn close_popup() {
    close(false);
}

// Closes the popup; `refocus` hands the keyboard back to the app that was in front.
fn close(refocus: bool) {
    let Some(popup) = POPUP.with(|popup| popup.borrow_mut().take()) else {
        return;
    };
    // SAFETY: tears down this thread's popup (taken out of POPUP first, so its messages find
    // nothing), then deletes its font.
    unsafe {
        let _ = RemoveWindowSubclass(popup.edit, Some(edit_proc), 1);
        let _ = DestroyWindow(popup.hwnd);
        let _ = DeleteObject(popup.font.into());
        if refocus && !popup.previous.is_invalid() {
            let _ = SetForegroundWindow(popup.previous);
        }
    }
}

fn paste_selected() {
    let selected = POPUP.with(|popup| {
        let popup = popup.borrow();
        let popup = popup.as_ref()?;
        // SAFETY: a list box query with no pointers.
        let row = unsafe { SendMessageW(popup.list, LB_GETCURSEL, None, None).0 };
        usize::try_from(row)
            .ok()
            .and_then(|row| popup.shown.get(row).copied())
    });
    let Some(index) = selected else { return };
    let item = ITEMS.with(|items| {
        items
            .borrow()
            .get(index)
            .map(|item| (item.text.clone(), item.dib.clone()))
    });
    close(true);
    let Some((text, dib)) = item else { return };
    if clipboard::set_text_and_picture(text.as_deref(), dib).is_ok() {
        clipboard::paste_when_released(|pasted| {
            if pasted {
                emit("history-pasted");
            }
        });
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    let key = wparam.0 as u16;
    match msg {
        WM_KEYDOWN if key == VK_UP.0 => move_selection(-1),
        WM_KEYDOWN if key == VK_DOWN.0 => move_selection(1),
        WM_KEYDOWN if key == VK_RETURN.0 => paste_selected(),
        WM_KEYDOWN if key == VK_ESCAPE.0 => close(true),
        // Enter and Esc would otherwise beep in a single-line box.
        WM_CHAR if wparam.0 == 0x0D || wparam.0 == 0x1B => {}
        // SAFETY: the edit control's own handling for everything else.
        _ => return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

unsafe extern "system" fn popup_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == EDIT_ID && code == EN_CHANGE {
                let edit = POPUP.with(|popup| popup.borrow().as_ref().map(|popup| popup.edit));
                if let Some(edit) = edit {
                    refill(&query(edit));
                }
            } else if id == LIST_ID && code == LBN_DBLCLK {
                paste_selected();
            }
            LRESULT(0)
        }
        // Clicking anywhere else closes it, like a menu.
        WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE => {
            let ours = POPUP.with(|popup| popup.borrow().as_ref().map(|popup| popup.hwnd));
            if ours == Some(hwnd) {
                close(false);
            }
            LRESULT(0)
        }
        // SAFETY: default handling with the arguments as received.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, MAX_ITEMS, MAX_TEXT, keepable, push};
    use std::collections::VecDeque;

    fn text(text: &str, sequence: u32) -> Item {
        Item {
            text: Some(text.to_string()),
            dib: None,
            sequence,
        }
    }

    #[test]
    fn newest_first_without_repeats_and_at_most_fifty() {
        let mut items = VecDeque::new();
        push(&mut items, text("a", 1));
        push(&mut items, text("b", 2));
        push(&mut items, text("a", 3));
        let order: Vec<_> = items.iter().map(|i| i.text.clone().unwrap()).collect();
        assert_eq!(order, ["a", "b"]);
        for n in 0..60 {
            push(&mut items, text(&n.to_string(), n));
        }
        assert_eq!(items.len(), MAX_ITEMS);
        assert_eq!(items[0].text.as_deref(), Some("59"));
    }

    #[test]
    fn big_or_blank_copies_are_skipped() {
        assert!(keepable(Some("x".repeat(MAX_TEXT + 1)), None, 1).is_none());
        assert!(keepable(Some("  \n".to_string()), None, 1).is_none());
        assert!(keepable(None, None, 1).is_none());
        let picture = keepable(Some("x".repeat(MAX_TEXT + 1)), Some(vec![0; 64]), 1).unwrap();
        assert!(picture.text.is_none() && picture.dib.is_some());
    }

    #[test]
    fn labels_and_search() {
        let item = text("Hello\n  big   world", 1);
        assert_eq!(item.label(), "Hello big world");
        assert!(item.matches("BIG"));
        assert!(!item.matches("nope"));
        let mut dib = vec![40, 0, 0, 0];
        dib.extend_from_slice(&1200i32.to_le_bytes());
        dib.extend_from_slice(&(-800i32).to_le_bytes());
        let picture = Item {
            text: None,
            dib: Some(dib),
            sequence: 2,
        };
        assert_eq!(picture.label(), "Image 1200 × 800");
        assert!(picture.matches("im"));
    }
}
