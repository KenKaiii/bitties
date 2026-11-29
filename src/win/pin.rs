//! Ctrl+Alt+Shift+P: floats the clipboard's picture on top of everything, by the cursor.
//! Drag to move, scroll to zoom, Ctrl+C copies it again, Esc or a double-click closes it.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BeginPaint, DIB_RGB_COLORS, EndPaint, HALFTONE, PAINTSTRUCT, SRCCOPY,
    SetBrushOrgEx, SetStretchBltMode, StretchDIBits,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowRect,
    HTCAPTION, HWND_TOPMOST, RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SetForegroundWindow,
    SetWindowPos, ShowWindow, WM_DESTROY, WM_KEYDOWN, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_NCLBUTTONDBLCLK, WM_PAINT, WNDCLASSW, WS_BORDER, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::audio::{self, Sound};
use super::{clipboard, emit_text, overlay};

const MIN_SIDE: f32 = 40.0;
const MAX_SCALE: f32 = 4.0;
const BI_BITFIELDS: u32 = 3;

/// Where the pixels start in a packed DIB, and its size.
#[derive(Debug, PartialEq, Eq)]
struct Layout {
    width: i32,
    height: i32,
    bits: usize,
}

// Header, then the colour masks (BI_BITFIELDS with the 40-byte header) or a palette, then pixels.
fn layout(dib: &[u8]) -> Option<Layout> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
    let header = u32_at(0)? as usize;
    if !(40..=124).contains(&header) {
        return None;
    }
    let width = u32_at(4)? as i32;
    let height = (u32_at(8)? as i32).checked_abs()?;
    let bit_count = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let compression = u32_at(16)?;
    let colours = u32_at(32)? as usize;
    let masks = if header == 40 && compression == BI_BITFIELDS {
        12
    } else {
        0
    };
    let palette = if bit_count <= 8 {
        if colours == 0 {
            1 << bit_count
        } else {
            colours
        }
    } else {
        colours
    };
    let bits = header + masks + palette * 4;
    (width > 0 && height > 0 && bits < dib.len()).then_some(Layout {
        width,
        height,
        bits,
    })
}

struct Pin {
    // u32s so the header Windows reads is 4-byte aligned.
    words: Vec<u32>,
    dib_len: usize,
    layout: Layout,
    scale: f32,
}

impl Pin {
    fn header(&self) -> *const BITMAPINFO {
        self.words.as_ptr().cast()
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: a byte view of the u32 buffer, limited to the DIB's own length.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.dib_len) }
    }
}

thread_local! {
    static PINS: RefCell<HashMap<usize, Pin>> = RefCell::new(HashMap::new());
}

fn register_class() {
    thread_local!(static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if REGISTERED.with(std::cell::Cell::get) {
        return;
    }
    // SAFETY: registers the pin window class once per thread; the name is a static wide string.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(pin_proc),
            hInstance: instance.into(),
            lpszClassName: w!("BittiesPin"),
            ..WNDCLASSW::default()
        };
        RegisterClassW(&raw const class);
    }
    REGISTERED.with(|done| done.set(true));
}

/// Opens a pin of the clipboard's picture; soft sound and a status line when there isn't one.
pub fn show() {
    let Some(dib) = clipboard::dib_image() else {
        empty();
        return;
    };
    let Some(layout) = layout(&dib) else {
        empty();
        return;
    };
    let mouse = overlay::cursor();
    let area = overlay::work_area(mouse);
    let (area_w, area_h) = (
        (area.right - area.left) as f32,
        (area.bottom - area.top) as f32,
    );
    let fit = (area_w * 0.6 / layout.width as f32)
        .min(area_h * 0.6 / layout.height as f32)
        .min(1.0);
    let width = ((layout.width as f32 * fit).round() as i32).max(1);
    let height = ((layout.height as f32 * fit).round() as i32).max(1);
    let x = (mouse.x - width / 2).clamp(area.left, (area.right - width).max(area.left));
    let y = (mouse.y - height / 2).clamp(area.top, (area.bottom - height).max(area.top));

    let mut words = vec![0u32; dib.len().div_ceil(4)];
    // SAFETY: `words` holds at least `dib.len()` bytes; the two buffers don't overlap.
    unsafe {
        std::ptr::copy_nonoverlapping(dib.as_ptr(), words.as_mut_ptr().cast::<u8>(), dib.len());
    }
    register_class();
    // SAFETY: a top-most popup of the class registered above, owned by this (helper) thread.
    let hwnd = unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("BittiesPin"),
            PCWSTR::null(),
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
    };
    let Ok(hwnd) = hwnd else {
        empty();
        return;
    };
    PINS.with(|pins| {
        pins.borrow_mut().insert(
            hwnd.0 as usize,
            Pin {
                words,
                dib_len: dib.len(),
                layout,
                scale: fit,
            },
        );
    });
    // SAFETY: shows the window just created; foreground may be refused, and a click focuses it then.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    audio::play(Sound::Open);
}

fn empty() {
    audio::play(Sound::Soft);
    emit_text(
        "pin-empty",
        "Copy an image first, then press Ctrl+Alt+Shift+P.",
    );
}

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: paints this window between BeginPaint and EndPaint; the DIB stays borrowed throughout.
    unsafe {
        let dc = BeginPaint(hwnd, &raw mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &raw mut client);
        PINS.with(|pins| {
            let pins = pins.borrow();
            let Some(pin) = pins.get(&(hwnd.0 as usize)) else {
                return;
            };
            let bytes = pin.bytes();
            SetStretchBltMode(dc, HALFTONE);
            let _ = SetBrushOrgEx(dc, 0, 0, None);
            StretchDIBits(
                dc,
                0,
                0,
                client.right,
                client.bottom,
                0,
                0,
                pin.layout.width,
                pin.layout.height,
                Some(bytes[pin.layout.bits..].as_ptr().cast()),
                pin.header(),
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        });
        let _ = EndPaint(hwnd, &raw const ps);
    }
}

// Grows or shrinks around the cursor, never below a thumbnail or past 4×.
fn zoom(hwnd: HWND, steps: f32, at: POINT) {
    let target = PINS.with(|pins| {
        let mut pins = pins.borrow_mut();
        let pin = pins.get_mut(&(hwnd.0 as usize))?;
        let (w, h) = (pin.layout.width as f32, pin.layout.height as f32);
        let smallest = MIN_SIDE / w.min(h).max(1.0);
        let next = (pin.scale * 1.1f32.powf(steps)).clamp(smallest, MAX_SCALE);
        if (next - pin.scale).abs() < f32::EPSILON {
            return None;
        }
        pin.scale = next;
        Some(((w * next).round() as i32, (h * next).round() as i32))
    });
    let Some((width, height)) = target else {
        return;
    };
    let mut frame = RECT::default();
    // SAFETY: reads and moves this window; no borrow of PINS is held while it gets messages.
    unsafe {
        let _ = GetWindowRect(hwnd, &raw mut frame);
        let (fw, fh) = (
            (frame.right - frame.left).max(1),
            (frame.bottom - frame.top).max(1),
        );
        let ax = (at.x - frame.left) as f32 / fw as f32;
        let ay = (at.y - frame.top) as f32 / fh as f32;
        let x = at.x - (width as f32 * ax).round() as i32;
        let y = at.y - (height as f32 * ay).round() as i32;
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        );
    }
}

fn copy_again(hwnd: HWND) {
    let dib = PINS.with(|pins| {
        pins.borrow()
            .get(&(hwnd.0 as usize))
            .map(|pin| pin.bytes().to_vec())
    });
    if let Some(dib) = dib
        && clipboard::set_dib(dib).is_ok()
    {
        overlay::show_copied_pill();
    }
}

fn close(hwnd: HWND) {
    // SAFETY: destroys a pin window on its own thread; WM_DESTROY drops its pixels.
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn pin_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        // The whole pin is a title bar, so Windows drags it.
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_NCLBUTTONDBLCLK => {
            close(hwnd);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = f32::from((wparam.0 >> 16) as u16 as i16) / 120.0;
            let at = POINT {
                x: i32::from(lparam.0 as u16 as i16),
                y: i32::from((lparam.0 >> 16) as u16 as i16),
            };
            zoom(hwnd, delta, at);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            // SAFETY: reads the calling thread's key state.
            let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
            if wparam.0 == usize::from(VK_ESCAPE.0) || (ctrl && wparam.0 == usize::from(b'W')) {
                close(hwnd);
            } else if ctrl && wparam.0 == usize::from(b'C') {
                copy_again(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PINS.with(|pins| pins.borrow_mut().remove(&(hwnd.0 as usize)));
            LRESULT(0)
        }
        // SAFETY: default handling with the arguments as received.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::{Layout, layout};

    fn header(size: u32, width: i32, height: i32, bits: u16, compression: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(&compression.to_le_bytes());
        out.resize(size as usize, 0);
        out
    }

    #[test]
    fn finds_the_pixels_after_header_masks_and_palette() {
        let mut plain = header(40, 2, -3, 32, 0);
        plain.extend_from_slice(&[0; 24]);
        assert_eq!(
            layout(&plain),
            Some(Layout {
                width: 2,
                height: 3,
                bits: 40
            })
        );
        let mut masked = header(40, 1, 1, 32, 3);
        masked.extend_from_slice(&[0; 16]);
        assert_eq!(layout(&masked).map(|l| l.bits), Some(52));
        let mut paletted = header(40, 1, 1, 8, 0);
        paletted.extend_from_slice(&[0; 1028]);
        assert_eq!(layout(&paletted).map(|l| l.bits), Some(40 + 1024));
        assert_eq!(layout(&[1, 2, 3]), None);
        assert_eq!(layout(&header(40, 0, 1, 32, 0)), None, "no pixels");
    }
}
