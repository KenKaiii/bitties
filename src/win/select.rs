//! Full-screen pickers over a frozen copy of the screen: drag an area, hover-pick a window
//! (Space switches between them) or, for the colour tool, a loupe. Each runs on its own
//! thread with its own message loop; the keyboard hook forwards Esc and Space to it.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BLENDFUNCTION, BeginPaint, BitBlt, CAPTUREBLT,
    COLORONCOLOR, CreateBitmap, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EndPaint, GetDC, HBITMAP, HDC, HGDIOBJ, InvalidateRect, PAINTSTRUCT, ReleaseDC,
    SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetMessageW, GetSystemMetrics, GetWindowLongW,
    GetWindowThreadProcessId, HCURSOR, HWND_TOPMOST, ICONINFO, IsIconic, IsWindowVisible,
    KillTimer, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursor, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, WDA_EXCLUDEFROMCAPTURE,
    WM_APP, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT,
    WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use super::draw::{self, Canvas};
use super::overlay::{self, Shot, Text, bitmap_info};
use super::sketch::{self, Cursor, Stroke};

const WM_PICK_CANCEL: u32 = WM_APP + 10;
const WM_PICK_SPACE: u32 = WM_APP + 11;
// The timer that redraws the pen lines while dragging.
const SHIMMER: usize = 1;
const SHIMMER_MS: u32 = 140;
// The open picker's window, so the keyboard hook can hand it Esc and Space.
static OPEN: AtomicUsize = AtomicUsize::new(0);

pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire) != 0
}

/// Esc cancels the open picker; Space switches area and window picking.
pub fn send_key(escape: bool) {
    let raw = OPEN.load(Ordering::Acquire);
    if raw != 0 {
        let msg = if escape {
            WM_PICK_CANCEL
        } else {
            WM_PICK_SPACE
        };
        // SAFETY: posting to a window handle; a stale one just fails.
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// The whole virtual screen, frozen when the picker opened, in a GDI memory DC.
pub struct Frozen {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    dim: Option<(HDC, HBITMAP, HGDIOBJ)>,
}

fn memory_bitmap(
    screen: HDC,
    width: i32,
    height: i32,
) -> Result<(HDC, HBITMAP, HGDIOBJ, *mut u8), String> {
    let info = bitmap_info(width, height);
    let mut bits = std::ptr::null_mut();
    // SAFETY: a DIB section selected into a fresh memory DC; Frozen's Drop releases both.
    unsafe {
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateDIBSection(
            Some(dc),
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut bits,
            None,
            0,
        )
        .map_err(|err| {
            let _ = DeleteDC(dc);
            format!("Couldn't capture the screen: {err}")
        })?;
        let previous = SelectObject(dc, bitmap.into());
        Ok((dc, bitmap, previous, bits.cast()))
    }
}

impl Frozen {
    pub fn capture(dimmed: bool) -> Result<Frozen, String> {
        // SAFETY: metrics queries and a BitBlt from the screen DC, released before returning.
        unsafe {
            let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            let screen = GetDC(None);
            let made = memory_bitmap(screen, width, height);
            let (dc, bitmap, previous, bits) = match made {
                Ok(made) => made,
                Err(err) => {
                    ReleaseDC(None, screen);
                    return Err(err);
                }
            };
            let copied = BitBlt(
                dc,
                0,
                0,
                width,
                height,
                Some(screen),
                left,
                top,
                SRCCOPY | CAPTUREBLT,
            );
            let mut frozen = Frozen {
                left,
                top,
                width,
                height,
                dc,
                bitmap,
                previous,
                bits,
                dim: None,
            };
            if dimmed && copied.is_ok() {
                // Mixed a third of the way to warm ink rather than black, as on the Mac: dark
                // enough to read as "Bitties is waiting" even over a dark desktop.
                if let Ok((dim_dc, dim_bitmap, dim_previous, dim_bits)) =
                    memory_bitmap(screen, width, height)
                {
                    let len = (width * height * 4) as usize;
                    let source = std::slice::from_raw_parts(bits, len);
                    let target = std::slice::from_raw_parts_mut(dim_bits, len);
                    let ink = draw::INK;
                    let ink = [ink.2, ink.1, ink.0].map(|value| (value * 255.0).round() as u16);
                    for (index, (out, value)) in target.iter_mut().zip(source).enumerate() {
                        *out = match ink.get(index % 4) {
                            Some(tint) => ((u16::from(*value) * 164 + tint * 92) / 256) as u8,
                            None => 255,
                        };
                    }
                    frozen.dim = Some((dim_dc, dim_bitmap, dim_previous));
                }
            }
            ReleaseDC(None, screen);
            copied.map_err(|err| format!("Couldn't capture the screen: {err}"))?;
            Ok(frozen)
        }
    }

    fn pixels(&self) -> &[u8] {
        // SAFETY: the DIB section holds width*height*4 bytes for as long as `self` lives.
        unsafe { std::slice::from_raw_parts(self.bits, (self.width * self.height * 4) as usize) }
    }

    /// BGRA of one screen pixel.
    pub fn pixel(&self, x: i32, y: i32) -> Option<[u8; 4]> {
        let (x, y) = (x - self.left, y - self.top);
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        let at = ((y * self.width + x) * 4) as usize;
        self.pixels()
            .get(at..at + 4)
            .and_then(|p| p.try_into().ok())
    }

    /// Top-down BGRA of `rect` (screen coordinates), clipped to the screen.
    pub fn crop(&self, rect: RECT) -> Option<(RECT, Vec<u8>)> {
        let left = rect.left.max(self.left);
        let top = rect.top.max(self.top);
        let right = rect.right.min(self.left + self.width);
        let bottom = rect.bottom.min(self.top + self.height);
        if right - left < 1 || bottom - top < 1 {
            return None;
        }
        let pixels = self.pixels();
        let mut out = Vec::with_capacity(((right - left) * (bottom - top) * 4) as usize);
        for y in top..bottom {
            let start = (((y - self.top) * self.width + (left - self.left)) * 4) as usize;
            out.extend_from_slice(&pixels[start..start + ((right - left) * 4) as usize]);
        }
        Some((
            RECT {
                left,
                top,
                right,
                bottom,
            },
            out,
        ))
    }

    fn blit(&self, target: HDC, rect: RECT, dim: bool) {
        let source = match (&self.dim, dim) {
            (Some((dc, _, _)), true) => *dc,
            _ => self.dc,
        };
        // SAFETY: copies between two live DCs; out-of-range parts are clipped by GDI.
        unsafe {
            let _ = BitBlt(
                target,
                rect.left - self.left,
                rect.top - self.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                Some(source),
                rect.left - self.left,
                rect.top - self.top,
                SRCCOPY,
            );
        }
    }

    pub fn paint_screen(&self, target: HDC, clip: RECT, dim: bool) {
        self.blit(target, clip, dim);
    }

    pub fn paint_bright(&self, target: HDC, rect: RECT) {
        self.blit(target, rect, false);
    }

    /// Paints the screen pixels in `source` blown up into `target_rect`, each as a crisp square.
    pub fn paint_zoomed(&self, target: HDC, source: RECT, target_rect: RECT) {
        // SAFETY: a stretch copy between two live DCs.
        unsafe {
            SetStretchBltMode(target, COLORONCOLOR);
            let _ = StretchBlt(
                target,
                target_rect.left - self.left,
                target_rect.top - self.top,
                target_rect.right - target_rect.left,
                target_rect.bottom - target_rect.top,
                Some(self.dc),
                source.left - self.left,
                source.top - self.top,
                source.right - source.left,
                source.bottom - source.top,
                SRCCOPY,
            );
        }
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        // SAFETY: undoes memory_bitmap for each bitmap this value made.
        unsafe {
            for (dc, bitmap, previous) in [(self.dc, self.bitmap, self.previous)]
                .into_iter()
                .chain(self.dim)
            {
                SelectObject(dc, previous);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
            }
        }
    }
}

pub enum Mouse {
    Down,
    Move,
    Up,
}

pub struct Reply {
    pub invalidate: Vec<RECT>,
    pub done: bool,
    pub capture: Option<bool>,
    /// Starts or stops the shimmer timer.
    pub timer: Option<bool>,
}

impl Reply {
    pub fn none() -> Reply {
        Reply {
            invalidate: Vec::new(),
            done: false,
            capture: None,
            timer: None,
        }
    }

    pub fn done() -> Reply {
        Reply {
            done: true,
            ..Reply::none()
        }
    }

    pub fn redraw(rects: Vec<RECT>) -> Reply {
        Reply {
            invalidate: rects,
            ..Reply::none()
        }
    }
}

/// One picker: what it paints over the frozen screen and how it answers the mouse and keys.
pub trait Tool {
    fn paint(&mut self, frozen: &Frozen, dc: HDC, clip: RECT);
    fn mouse(&mut self, event: Mouse, at: POINT) -> Reply;
    fn cancel(&mut self) -> Reply;
    fn space(&mut self) -> Reply {
        Reply::none()
    }
    /// The shimmer timer fired.
    fn tick(&mut self) -> Reply {
        Reply::none()
    }
    fn cursor(&self) -> Cursor {
        Cursor::Pencil
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any>;
}

struct Session {
    tool: Box<dyn Tool>,
    frozen: Frozen,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

pub fn inflate(rect: RECT, by: i32) -> RECT {
    RECT {
        left: rect.left - by,
        top: rect.top - by,
        right: rect.right + by,
        bottom: rect.bottom + by,
    }
}

fn register_class() {
    thread_local!(static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if REGISTERED.with(std::cell::Cell::get) {
        return;
    }
    // SAFETY: registers the picker class for this thread; the name is a static wide string.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(picker_proc),
            hInstance: instance.into(),
            lpszClassName: w!("BittiesPicker"),
            ..WNDCLASSW::default()
        };
        RegisterClassW(&raw const class);
    }
    REGISTERED.with(|done| done.set(true));
}

/// Shows `tool` over a frozen screen until it's done, then hands both back.
pub fn run<T: Tool + 'static>(
    tool: T,
    dimmed: bool,
    on_open: impl FnOnce(),
) -> Result<(T, Frozen), String> {
    super::init_thread(false);
    let frozen = Frozen::capture(dimmed)?;
    register_class();
    let (left, top, width, height) = (frozen.left, frozen.top, frozen.width, frozen.height);
    SESSION.with(|session| {
        *session.borrow_mut() = Some(Session {
            tool: Box::new(tool),
            frozen,
        });
    });
    // SAFETY: creates, shows and later destroys this thread's own picker window, pumping its
    // messages in between; the session it reads lives in this thread's SESSION slot.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|err| err.to_string())?;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("BittiesPicker"),
            PCWSTR::null(),
            WS_POPUP,
            left,
            top,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|err| format!("Couldn't open the picker: {err}"))?;
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        OPEN.store(hwnd.0 as usize, Ordering::Release);
        on_open();
        let mut msg = MSG::default();
        while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
        OPEN.store(0, Ordering::Release);
        let _ = DestroyWindow(hwnd);
    }
    let session = SESSION
        .with(|session| session.borrow_mut().take())
        .ok_or("The picker closed unexpectedly.")?;
    let tool = session
        .tool
        .into_any()
        .downcast::<T>()
        .map_err(|_| "The picker closed unexpectedly.")?;
    Ok((*tool, session.frozen))
}

fn point(hwnd: HWND, lparam: LPARAM) -> POINT {
    let _ = hwnd;
    let x = i32::from((lparam.0 & 0xFFFF) as u16 as i16);
    let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16);
    let (left, top) = SESSION.with(|session| {
        session
            .try_borrow()
            .ok()
            .and_then(|session| session.as_ref().map(|s| (s.frozen.left, s.frozen.top)))
            .unwrap_or((0, 0))
    });
    POINT {
        x: x + left,
        y: y + top,
    }
}

unsafe extern "system" fn picker_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let reply = match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR => {
            let kind = SESSION.with(|session| {
                session
                    .try_borrow()
                    .ok()
                    .and_then(|session| session.as_ref().map(|s| s.tool.cursor()))
            });
            set_drawn_cursor(kind.unwrap_or(Cursor::Pencil));
            return LRESULT(1);
        }
        WM_TIMER => with_tool(|tool| tool.tick()),
        WM_PAINT => {
            paint(hwnd);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => with_tool(|tool| tool.mouse(Mouse::Down, point(hwnd, lparam))),
        WM_MOUSEMOVE => with_tool(|tool| tool.mouse(Mouse::Move, point(hwnd, lparam))),
        WM_LBUTTONUP => with_tool(|tool| tool.mouse(Mouse::Up, point(hwnd, lparam))),
        WM_RBUTTONDOWN | WM_PICK_CANCEL => with_tool(|tool| tool.cancel()),
        WM_PICK_SPACE => with_tool(|tool| tool.space()),
        // SAFETY: default handling with the arguments as received.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    };
    if let Some(reply) = reply {
        apply(hwnd, reply);
    }
    LRESULT(0)
}

// Borrows the tool only for the call, so window calls made afterwards can't re-enter it.
fn with_tool(call: impl FnOnce(&mut dyn Tool) -> Reply) -> Option<Reply> {
    SESSION.with(|session| {
        let mut session = session.try_borrow_mut().ok()?;
        let session = session.as_mut()?;
        Some(call(session.tool.as_mut()))
    })
}

fn apply(hwnd: HWND, reply: Reply) {
    let (left, top) = SESSION.with(|session| {
        session
            .borrow()
            .as_ref()
            .map_or((0, 0), |s| (s.frozen.left, s.frozen.top))
    });
    // SAFETY: plain window calls on this thread's picker window.
    unsafe {
        for rect in reply.invalidate {
            let client = RECT {
                left: rect.left - left,
                top: rect.top - top,
                right: rect.right - left,
                bottom: rect.bottom - top,
            };
            let _ = InvalidateRect(Some(hwnd), Some(&raw const client), false);
        }
        match reply.capture {
            Some(true) => {
                SetCapture(hwnd);
            }
            Some(false) => {
                let _ = ReleaseCapture();
            }
            None => {}
        }
        match reply.timer {
            Some(true) => {
                SetTimer(Some(hwnd), SHIMMER, SHIMMER_MS, None);
            }
            Some(false) => {
                let _ = KillTimer(Some(hwnd), SHIMMER);
            }
            None => {}
        }
        if reply.done {
            PostQuitMessage(0);
        }
    }
}

fn paint(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    // SAFETY: BeginPaint/EndPaint around drawing into a back buffer the size of the dirty area.
    unsafe {
        let dc = BeginPaint(hwnd, &raw mut paint);
        SESSION.with(|session| {
            let Ok(mut session) = session.try_borrow_mut() else {
                return;
            };
            let Some(session) = session.as_mut() else {
                return;
            };
            let (left, top) = (session.frozen.left, session.frozen.top);
            let dirty = paint.rcPaint;
            let clip = RECT {
                left: dirty.left + left,
                top: dirty.top + top,
                right: dirty.right + left,
                bottom: dirty.bottom + top,
            };
            // Draw the whole frame off screen first so the outline never flickers.
            let Ok((back, bitmap, previous, _)) =
                memory_bitmap(dc, session.frozen.width, session.frozen.height)
            else {
                return;
            };
            session.tool.paint(&session.frozen, back, clip);
            let _ = BitBlt(
                dc,
                dirty.left,
                dirty.top,
                dirty.right - dirty.left,
                dirty.bottom - dirty.top,
                Some(back),
                dirty.left,
                dirty.top,
                SRCCOPY,
            );
            SelectObject(back, previous);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(back);
        });
        let _ = EndPaint(hwnd, &raw const paint);
    }
}

// Drawn cursors by kind and display scale (percent), made once and kept for the life of the process.
static CURSORS: Mutex<Vec<(Cursor, i32, usize)>> = Mutex::new(Vec::new());

/// Shows a drawn cursor, sized for the monitor under the pointer.
pub fn set_drawn_cursor(kind: Cursor) {
    let scale = overlay::scale_at(overlay::cursor());
    let key = (scale * 100.0).round() as i32;
    let mut cursors = CURSORS.lock().unwrap_or_else(PoisonError::into_inner);
    let found = cursors
        .iter()
        .find(|(cached, at, _)| *cached == kind && *at == key)
        .map(|&(_, _, handle)| handle);
    let Some(handle) = found.or_else(|| {
        let handle = make_cursor(kind, scale)?;
        cursors.push((kind, key, handle));
        Some(handle)
    }) else {
        return;
    };
    // SAFETY: a cursor this process made and never destroys.
    unsafe {
        SetCursor(Some(HCURSOR(handle as *mut _)));
    }
}

fn make_cursor(kind: Cursor, scale: f32) -> Option<usize> {
    let (canvas, (x, y)) = kind.image(scale);
    let (width, height) = (canvas.width, canvas.height);
    let pixels = sketch::straight_bgra(&canvas);
    let info = bitmap_info(width, height);
    // An all-clear AND mask: the colour bitmap's own alpha shapes the cursor.
    let stride = ((width + 15) / 16 * 2) as usize;
    let mask_bits = vec![0u8; stride * height as usize];
    // SAFETY: a DIB section filled with exactly its own size of pixels and a mask bitmap, both
    // deleted once CreateIconIndirect has copied them.
    unsafe {
        let mut bits = std::ptr::null_mut();
        let colour = CreateDIBSection(
            None,
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut bits,
            None,
            0,
        )
        .ok()?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
        let mask = CreateBitmap(width, height, 1, 1, Some(mask_bits.as_ptr().cast()));
        let info = ICONINFO {
            fIcon: false.into(),
            xHotspot: x as u32,
            yHotspot: y as u32,
            hbmMask: mask,
            hbmColor: colour,
        };
        let made = CreateIconIndirect(&raw const info);
        let _ = DeleteObject(mask.into());
        let _ = DeleteObject(colour.into());
        made.ok().map(|icon| icon.0 as usize)
    }
}

/// Lays a drawn canvas over `dc` with its top-left at (left, top) in screen coordinates.
fn blend(frozen: &Frozen, dc: HDC, canvas: &Canvas, left: i32, top: i32) {
    let Ok((source, bitmap, previous, bits)) = memory_bitmap(dc, canvas.width, canvas.height)
    else {
        return;
    };
    let pixels = canvas.bgra();
    // SAFETY: fills a DIB section of exactly this size, alpha-blends it onto a live DC, then
    // undoes memory_bitmap.
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits, pixels.len());
        let _ = AlphaBlend(
            dc,
            left - frozen.left,
            top - frozen.top,
            canvas.width,
            canvas.height,
            source,
            0,
            0,
            canvas.width,
            canvas.height,
            BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            },
        );
        SelectObject(source, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(source);
    }
}

fn overlaps(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Pen strokes (screen coordinates) painted on one canvas covering `area`.
pub fn paint_strokes(frozen: &Frozen, dc: HDC, strokes: &[Stroke], area: RECT) {
    let mut canvas = Canvas::new(area.right - area.left, area.bottom - area.top);
    for stroke in strokes {
        stroke.paint(&mut canvas, (area.left as f32, area.top as f32));
    }
    blend(frozen, dc, &canvas, area.left, area.top);
}

/// How far a sketched edge reaches outside its rect, in whole pixels.
pub fn edge_pad(scale: f32) -> i32 {
    sketch::edge_reach(scale).ceil() as i32
}

/// The pen-sketched edge round `rect` (screen coordinates), in strips along each side so a big
/// area stays quick; strips outside `clip` are skipped.
pub fn paint_edge(frozen: &Frozen, dc: HDC, rect: RECT, seed: u32, scale: f32, clip: RECT) {
    let strokes = sketch::edge(
        (
            rect.left as f32,
            rect.top as f32,
            (rect.right - rect.left) as f32,
            (rect.bottom - rect.top) as f32,
        ),
        seed,
        scale,
    );
    let bounds = (rect.left, rect.top, rect.right, rect.bottom);
    for (left, top, right, bottom) in sketch::strips(bounds, edge_pad(scale)) {
        let strip = RECT {
            left,
            top,
            right,
            bottom,
        };
        if overlaps(strip, clip) {
            paint_strokes(frozen, dc, &strokes, strip);
        }
    }
}

/// The room a tag's pen outline needs round its rect.
pub fn tag_margin(scale: f32) -> i32 {
    (3.0 * scale).ceil() as i32
}

/// A drawn paper tag over `rect` (screen coordinates) with `text` centred in ink.
pub fn paint_tag(
    frozen: &Frozen,
    dc: HDC,
    rect: RECT,
    text: &str,
    size: i32,
    seed: u32,
    scale: f32,
) {
    let margin = tag_margin(scale);
    let outer = inflate(rect, margin);
    let mut canvas = Canvas::new(outer.right - outer.left, outer.bottom - outer.top);
    sketch::tag(&mut canvas, margin as f32, seed, scale);
    blend(frozen, dc, &canvas, outer.left, outer.top);
    let (width, height) = overlay::measure(text, size);
    overlay::draw_text(
        dc,
        &Text {
            content: text.to_string(),
            x: rect.left + (rect.right - rect.left - width) / 2 - frozen.left,
            y: rect.top + (rect.bottom - rect.top - height) / 2 - frozen.top,
            size,
            colour: draw::INK,
        },
    );
}

/// The hint tag, centred on the monitor under the cursor, until the drag starts.
pub fn hint_rect(text: &str) -> (RECT, i32, f32) {
    let mouse = overlay::cursor();
    let scale = overlay::scale_at(mouse);
    let size = (14.0 * scale).round() as i32;
    let (text_width, _) = overlay::measure(text, size);
    let area = overlay::work_area(mouse);
    let width = text_width + (36.0 * scale) as i32;
    let height = (36.0 * scale) as i32;
    let left = area.left + (area.right - area.left - width) / 2;
    let top = area.top + (area.bottom - area.top - height) / 2;
    (
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        },
        size,
        scale,
    )
}

/// Everything the hint tag paints, for redrawing it.
pub fn hint_area(text: &str) -> RECT {
    let (rect, _, scale) = hint_rect(text);
    inflate(rect, tag_margin(scale))
}

/// The virtual screen (every monitor) in screen coordinates.
pub fn virtual_screen() -> RECT {
    // SAFETY: metrics queries with no pointers.
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        RECT {
            left,
            top,
            right: left + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: top + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

pub fn paint_hint(frozen: &Frozen, dc: HDC, text: &str) {
    let (rect, size, scale) = hint_rect(text);
    paint_tag(frozen, dc, rect, text, size, 13, scale);
}

/// A window that can be picked: on screen, not Bitties', not the desktop or a see-through overlay.
fn pickable(hwnd: HWND, own: u32) -> Option<RECT> {
    // SAFETY: read-only window queries with valid out-pointers sized for their types.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        if pid == own {
            return None;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        if cloaked != 0 {
            return None;
        }
        let mut class = [0u16; 32];
        let len = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..len]);
        if class == "Progman" || class == "WorkerW" {
            return None;
        }
        let mut rect = RECT::default();
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()?;
        (rect.right - rect.left >= 8 && rect.bottom - rect.top >= 8).then_some(rect)
    }
}

/// On-screen windows, front to back, by their visible frame.
fn windows_on_screen() -> Vec<RECT> {
    struct Found {
        own: u32,
        rects: Vec<RECT>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is the &mut Found passed to EnumWindows below, alive for the whole call.
        let found = unsafe { &mut *(lparam.0 as *mut Found) };
        if let Some(rect) = pickable(hwnd, found.own) {
            found.rects.push(rect);
        }
        BOOL(1)
    }
    let mut found = Found {
        own: std::process::id(),
        rects: Vec::new(),
    };
    // SAFETY: the callback only touches `found`, which outlives the call.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM((&raw mut found) as isize));
    }
    found.rects
}

fn contains(rect: &RECT, at: POINT) -> bool {
    at.x >= rect.left && at.x < rect.right && at.y >= rect.top && at.y < rect.bottom
}

pub fn normalised(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

/// Drag an area, or hover and click a window; Space switches. Recording only drags.
struct Picker {
    window_mode: bool,
    recording: bool,
    windows: Vec<RECT>,
    start: Option<POINT>,
    current: Option<POINT>,
    hover: Option<RECT>,
    chosen: Option<(RECT, bool)>,
    scale: f32,
    // Bumped by the shimmer timer while dragging, and when the hovered window changes.
    seed: u32,
    hover_seed: u32,
}

const RECORD_HINT: &str = "Drag to record an area  ·  Esc to cancel";

impl Picker {
    fn selection(&self) -> Option<RECT> {
        Some(normalised(self.start?, self.current?))
    }

    fn marked(&self) -> Option<RECT> {
        if self.window_mode {
            self.hover
        } else {
            self.selection()
        }
    }

    // A window's outline sits just outside it, so the pen never hides the window's own edge.
    fn window_gap(&self) -> i32 {
        (4.0 * self.scale).round() as i32
    }

    // The size on a paper tag below and right of the pointer, flipped to stay on its monitor.
    fn size_tag(&self) -> Option<(RECT, String, i32)> {
        let rect = self.selection()?;
        let at = self.current?;
        let text = format!(
            "{} \u{d7} {}",
            rect.right - rect.left,
            rect.bottom - rect.top
        );
        let size = (13.0 * self.scale).round() as i32;
        let (text_width, text_height) = overlay::measure(&text, size);
        let width = text_width + (24.0 * self.scale) as i32;
        let height = text_height + (12.0 * self.scale) as i32;
        let gap = (16.0 * self.scale) as i32;
        let edge = (6.0 * self.scale) as i32;
        let area = overlay::work_area(at);
        let mut left = at.x + gap;
        let mut top = at.y + gap;
        if left + width > area.right - edge {
            left = at.x - gap - width;
        }
        if top + height > area.bottom - edge {
            top = at.y - gap - height;
        }
        let tag = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        Some((tag, text, size))
    }

    // Everything the selection paints beyond the bright area: its pen edge and size tag.
    fn dirty(&self) -> Vec<RECT> {
        let pad = edge_pad(self.scale) + self.window_gap();
        let edge = self.marked().map(|rect| inflate(rect, pad));
        let tag = self
            .size_tag()
            .map(|(tag, _, _)| inflate(tag, tag_margin(self.scale)));
        edge.into_iter().chain(tag).collect()
    }

    fn hovered(&self, at: POINT) -> Option<RECT> {
        self.windows.iter().find(|rect| contains(rect, at)).copied()
    }
}

impl Tool for Picker {
    fn paint(&mut self, frozen: &Frozen, dc: HDC, clip: RECT) {
        frozen.paint_screen(dc, clip, true);
        if let Some(rect) = self.marked() {
            frozen.paint_bright(dc, rect);
            if self.window_mode {
                let seed = self.hover_seed.wrapping_mul(31);
                let around = inflate(rect, self.window_gap());
                paint_edge(frozen, dc, around, seed, self.scale, clip);
            } else {
                paint_edge(
                    frozen,
                    dc,
                    rect,
                    self.seed.wrapping_mul(31),
                    self.scale,
                    clip,
                );
                if let Some((tag, text, size)) = self.size_tag() {
                    let seed = self.seed.wrapping_add(text.len() as u32 * 97);
                    paint_tag(frozen, dc, tag, &text, size, seed, self.scale);
                }
            }
        } else if self.recording {
            paint_hint(frozen, dc, RECORD_HINT);
        }
    }

    fn mouse(&mut self, event: Mouse, at: POINT) -> Reply {
        let before = self.dirty();
        let hint = (self.recording && self.start.is_none()).then(|| hint_area(RECORD_HINT));
        let mut reply = Reply::none();
        match event {
            Mouse::Down if !self.window_mode => {
                self.start = Some(at);
                self.current = Some(at);
                reply.capture = Some(true);
                reply.timer = (!overlay::reduce_motion()).then_some(true);
            }
            Mouse::Move if self.window_mode => {
                let hover = self.hovered(at);
                if hover != self.hover {
                    self.hover = hover;
                    self.hover_seed = self.hover_seed.wrapping_add(1);
                }
            }
            Mouse::Move if self.start.is_some() => self.current = Some(at),
            Mouse::Up if self.window_mode => {
                if let Some(rect) = self.hover {
                    self.chosen = Some((rect, false));
                    return Reply::done();
                }
            }
            Mouse::Up if self.start.is_some() => {
                self.current = Some(at);
                reply.capture = Some(false);
                reply.timer = Some(false);
                let min = if self.recording { 8 } else { 2 };
                if let Some(rect) = self.selection()
                    && rect.right - rect.left >= min
                    && rect.bottom - rect.top >= min
                {
                    self.chosen = Some((rect, true));
                    reply.done = true;
                    return reply;
                }
                // A click without a drag: start over.
                self.start = None;
                self.current = None;
            }
            _ => {}
        }
        reply.invalidate = before.into_iter().chain(self.dirty()).chain(hint).collect();
        reply
    }

    fn cancel(&mut self) -> Reply {
        self.chosen = None;
        Reply::done()
    }

    fn space(&mut self) -> Reply {
        if self.recording || self.start.is_some() {
            return Reply::none();
        }
        self.window_mode = !self.window_mode;
        if self.window_mode {
            self.hover = self.hovered(overlay::cursor());
            self.hover_seed = self.hover_seed.wrapping_add(1);
        }
        let everything = RECT {
            left: i32::MIN / 2,
            top: i32::MIN / 2,
            right: i32::MAX / 2,
            bottom: i32::MAX / 2,
        };
        Reply::redraw(vec![everything])
    }

    // Redraws the pen lines a few times a second while dragging, like a hand-drawn cartoon line.
    fn tick(&mut self) -> Reply {
        if self.start.is_none() {
            return Reply {
                timer: Some(false),
                ..Reply::none()
            };
        }
        self.seed = self.seed.wrapping_add(1);
        Reply::redraw(self.dirty())
    }

    fn cursor(&self) -> Cursor {
        if self.window_mode {
            Cursor::Camera
        } else {
            Cursor::Pencil
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

fn picker(window_mode: bool, recording: bool) -> Picker {
    let scale = overlay::scale_at(overlay::cursor());
    let windows = if recording {
        Vec::new()
    } else {
        windows_on_screen()
    };
    let hover = window_mode
        .then(|| {
            windows
                .iter()
                .find(|rect| contains(rect, overlay::cursor()))
                .copied()
        })
        .flatten();
    Picker {
        window_mode,
        recording,
        windows,
        start: None,
        current: None,
        hover,
        chosen: None,
        scale,
        seed: 1,
        hover_seed: 1,
    }
}

/// Lets the user drag an area or pick a window; `None` when they cancel.
pub fn shot(window_mode: bool, on_open: impl FnOnce()) -> Result<Option<Shot>, String> {
    let (picker, frozen) = run(picker(window_mode, false), true, on_open)?;
    let Some((rect, card)) = picker.chosen else {
        return Ok(None);
    };
    let Some((rect, bgra)) = frozen.crop(rect) else {
        return Ok(None);
    };
    Ok(Some(Shot {
        left: rect.left,
        top: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        bgra,
        card,
    }))
}

/// Lets the user drag the area to record; `None` when they cancel or the drag is too small.
pub fn area_to_record() -> Result<Option<RECT>, String> {
    let (picker, _) = run(picker(false, true), true, || {})?;
    Ok(picker.chosen.map(|(rect, _)| rect))
}

#[cfg(test)]
mod tests {
    use super::{contains, inflate, normalised};
    use windows::Win32::Foundation::{POINT, RECT};

    #[test]
    fn drags_in_any_direction_make_the_same_area() {
        let a = POINT { x: 50, y: 10 };
        let b = POINT { x: 10, y: 40 };
        let rect = RECT {
            left: 10,
            top: 10,
            right: 50,
            bottom: 40,
        };
        assert_eq!(normalised(a, b), rect);
        assert_eq!(normalised(b, a), rect);
        assert!(contains(&rect, POINT { x: 10, y: 10 }));
        assert!(
            !contains(&rect, POINT { x: 50, y: 20 }),
            "right edge is outside"
        );
        assert_eq!(inflate(rect, 2).left, 8);
    }
}
