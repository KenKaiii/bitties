//! The little pills by the cursor (Hum's wave, "snap! it's on your clipboard", the recording
//! Stop button) and the scoop of a fresh screenshot into the cursor. All live on the helper
//! thread as click-through, never-focused layered windows kept out of screen captures.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
    BLENDFUNCTION, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteDC, DeleteObject, FF_DONTCARE, FW_SEMIBOLD, GetDC,
    GetMonitorInfoW, GetTextExtentPoint32W, HDC, HFONT, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT, TextOutW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, HWND_TOPMOST, MA_NOACTIVATE, RegisterClassW,
    SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_SETCURSOR, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::audio::{self, Sound};
use super::draw::{self, Art, Canvas, Rgb};
use super::sketch::Cursor;
use super::{after, cancel, every};

const PILL_HEIGHT: f32 = 30.0;
const CURSOR_GAP: f32 = 14.0;
// Room around each pill for its shadow.
const MARGIN: f32 = 8.0;
const FRAME_MS: u32 = 16;

// The Stop pill is the only one that takes clicks.
static STOP_HWND: AtomicUsize = AtomicUsize::new(0);

/// A screenshot just taken, for the scoop: where it was on screen and its pixels.
pub struct Shot {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Top-down BGRA.
    pub bgra: Vec<u8>,
    /// Areas get an oat photo card; window shots are shown as they are.
    pub card: bool,
}

static LAST_SHOT: Mutex<Option<Shot>> = Mutex::new(None);

pub fn remember_shot(shot: Shot) {
    *LAST_SHOT.lock().unwrap_or_else(PoisonError::into_inner) = Some(shot);
}

pub fn forget_shot() {
    LAST_SHOT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
}

pub struct Text {
    pub content: String,
    pub x: i32,
    pub y: i32,
    pub size: i32,
    pub colour: Rgb,
}

pub struct Layered {
    hwnd: HWND,
    visible: bool,
}

fn register_class() {
    thread_local!(static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if REGISTERED.with(std::cell::Cell::get) {
        return;
    }
    // SAFETY: registers the pill window class once per thread; the name is a static wide string.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(pill_proc),
            hInstance: instance.into(),
            lpszClassName: w!("BittiesPill"),
            ..WNDCLASSW::default()
        };
        RegisterClassW(&raw const class);
    }
    REGISTERED.with(|done| done.set(true));
}

unsafe extern "system" fn pill_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let stop = STOP_HWND.load(Ordering::Acquire) == hwnd.0 as usize;
    match msg {
        // Clicking a pill must never take focus from the app being recorded or typed into.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR if stop => {
            super::select::set_drawn_cursor(Cursor::OpenHand);
            LRESULT(1)
        }
        // The open hand closes while the Stop pill is held down.
        WM_LBUTTONDOWN if stop => {
            super::select::set_drawn_cursor(Cursor::ClosedHand);
            LRESULT(0)
        }
        WM_LBUTTONUP if stop => {
            super::recorder::stop();
            LRESULT(0)
        }
        // SAFETY: default handling with the arguments as received.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl Layered {
    pub fn new(clickable: bool) -> Option<Layered> {
        register_class();
        let mut ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if !clickable {
            ex |= WS_EX_TRANSPARENT;
        }
        // SAFETY: creates a popup of the class registered above on this (the helper) thread.
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let hwnd = CreateWindowExW(
                ex,
                w!("BittiesPill"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .ok()?;
            // Keeps the pills out of Bitties' own screenshots and recordings.
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            Some(Layered {
                hwnd,
                visible: false,
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Shows premultiplied top-down BGRA at (x, y), with `texts` drawn over opaque parts.
    pub fn present(
        &mut self,
        bgra: &[u8],
        width: i32,
        height: i32,
        at: (i32, i32),
        opacity: f32,
        texts: &[Text],
    ) {
        // SAFETY: a memory DC and DIB section sized for `bgra`, released before returning;
        // `bits` points at width*height*4 bytes owned by the DIB while it's selected.
        unsafe {
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let info = bitmap_info(width, height);
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(
                Some(memory),
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            ) else {
                let _ = DeleteDC(memory);
                ReleaseDC(None, screen);
                return;
            };
            let previous = SelectObject(memory, bitmap.into());
            let len = (width * height * 4) as usize;
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), len);
            pixels.copy_from_slice(&bgra[..len]);
            if !texts.is_empty() {
                for text in texts {
                    draw_text(memory, text);
                }
                // GDI clears alpha where it draws; text only ever sits on the opaque body.
                for (pixel, source) in pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(bgra.as_chunks::<4>().0)
                {
                    if source[3] == 255 {
                        pixel[3] = 255;
                    }
                }
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0) as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let target = POINT { x: at.0, y: at.1 };
            let size = SIZE {
                cx: width,
                cy: height,
            };
            let origin = POINT { x: 0, y: 0 };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                Some(screen),
                Some(&raw const target),
                Some(&raw const size),
                Some(memory),
                Some(&raw const origin),
                COLORREF(0),
                Some(&raw const blend),
                ULW_ALPHA,
            );
            SelectObject(memory, previous);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            if !self.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn present_canvas(
        &mut self,
        canvas: &Canvas,
        at: (i32, i32),
        opacity: f32,
        texts: &[Text],
    ) {
        self.present(
            &canvas.bgra(),
            canvas.width,
            canvas.height,
            at,
            opacity,
            texts,
        );
    }

    pub fn hide(&mut self) {
        if self.visible {
            // SAFETY: hides this thread's own window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }
}

pub fn bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: rows run from the top.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    }
}

fn font(size: i32) -> HFONT {
    // SAFETY: creates a GDI font; callers delete it.
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            FF_DONTCARE.0 as u32,
            w!("Segoe UI"),
        )
    }
}

fn colorref(Rgb(r, g, b): Rgb) -> COLORREF {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    COLORREF(byte(r) | (byte(g) << 8) | (byte(b) << 16))
}

pub fn draw_text(dc: HDC, text: &Text) {
    let chars: Vec<u16> = text.content.encode_utf16().collect();
    // SAFETY: GDI calls on a live DC; the font is selected out and deleted again.
    unsafe {
        let font = font(text.size);
        let previous = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, colorref(text.colour));
        let _ = TextOutW(dc, text.x, text.y, &chars);
        SelectObject(dc, previous);
        let _ = DeleteObject(font.into());
    }
}

/// Width and height of `text` at `size` pixels.
pub fn measure(text: &str, size: i32) -> (i32, i32) {
    let chars: Vec<u16> = text.encode_utf16().collect();
    let mut extent = SIZE::default();
    // SAFETY: measures with a temporary memory DC and font, both released.
    unsafe {
        let dc = CreateCompatibleDC(None);
        let font = font(size);
        let previous = SelectObject(dc, font.into());
        let _ = GetTextExtentPoint32W(dc, &chars, &raw mut extent);
        SelectObject(dc, previous);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
    }
    (extent.cx, extent.cy)
}

pub fn cursor() -> POINT {
    let mut point = POINT::default();
    // SAFETY: a valid out-pointer.
    unsafe {
        let _ = GetCursorPos(&raw mut point);
    }
    point
}

/// Display scale of the monitor under `point` (1.0 at 100%).
pub fn scale_at(point: POINT) -> f32 {
    let (mut x, mut y) = (96, 96);
    // SAFETY: plain queries with valid out-pointers.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut x, &raw mut y);
    }
    x as f32 / 96.0
}

pub fn work_area(point: POINT) -> RECT {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    // SAFETY: as above.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(monitor, &raw mut info);
    }
    info.rcWork
}

/// Animations stay still when Windows' "Animation effects" is off.
pub fn reduce_motion() -> bool {
    let mut on = windows::core::BOOL(1);
    // SAFETY: reads one BOOL setting into a valid out-pointer.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    !on.as_bool()
}

/// Under and to the right of the cursor, flipped to stay inside the screen near its edges.
fn by_cursor(width: f32, height: f32, scale: f32) -> (i32, i32) {
    let mouse = cursor();
    let area = work_area(mouse);
    let gap = CURSOR_GAP * scale;
    let mut x = mouse.x as f32 + gap;
    let mut y = mouse.y as f32 + gap;
    if x + width > area.right as f32 {
        x = mouse.x as f32 - gap - width;
    }
    if y + height > area.bottom as f32 {
        y = mouse.y as f32 - gap - height;
    }
    (x.round() as i32, y.round() as i32)
}

struct Wave {
    window: Layered,
    timer: Option<usize>,
    level: f32,
    working: bool,
    // Hands-free: a little lock at the end of the pill.
    locked: bool,
}

struct Copied {
    window: Layered,
    timer: Option<usize>,
    shown: u32,
    shown_at: Instant,
    text: &'static str,
}

struct Scoop {
    window: Layered,
    timer: Option<usize>,
    played: u32,
}

struct Stop {
    window: Layered,
    timer: Option<usize>,
    since: Instant,
    area: RECT,
}

thread_local! {
    static WAVE: RefCell<Option<Wave>> = const { RefCell::new(None) };
    static COPIED: RefCell<Option<Copied>> = const { RefCell::new(None) };
    static SCOOP: RefCell<Option<Scoop>> = const { RefCell::new(None) };
    static STOP: RefCell<Option<Stop>> = const { RefCell::new(None) };
    static STARTED: Instant = Instant::now();
}

fn seconds() -> f32 {
    STARTED.with(Instant::elapsed).as_secs_f32()
}

pub fn show_wave(locked: bool) {
    WAVE.with(|wave| {
        let mut wave = wave.borrow_mut();
        if wave.is_none() {
            *wave = Layered::new(false).map(|window| Wave {
                window,
                timer: None,
                level: 0.0,
                working: false,
                locked: false,
            });
        }
        let Some(wave) = wave.as_mut() else { return };
        wave.level = 0.0;
        wave.working = false;
        wave.locked = locked;
        let _ = audio::take_level();
        if wave.timer.is_none() {
            wave.timer = Some(every(FRAME_MS, tick_wave));
        }
    });
    tick_wave();
}

pub fn wave_working() {
    WAVE.with(|wave| {
        if let Some(wave) = wave.borrow_mut().as_mut() {
            wave.working = true;
        }
    });
}

pub fn hide_wave() {
    WAVE.with(|wave| {
        if let Some(wave) = wave.borrow_mut().as_mut() {
            if let Some(timer) = wave.timer.take() {
                cancel(timer);
            }
            wave.window.hide();
        }
    });
}

// Bars stay put: tallest in the middle, each swaying slowly at its own pace so speech looks alive.
const BAR_SHAPE: [f32; 9] = [0.35, 0.55, 0.75, 0.9, 1.0, 0.9, 0.75, 0.55, 0.35];
const BAR_SWAY: [(f32, f32); 9] = [
    (2.1, 0.0),
    (2.9, 1.7),
    (2.4, 3.1),
    (3.3, 0.9),
    (2.7, 2.4),
    (3.1, 4.2),
    (2.3, 1.2),
    (2.8, 3.6),
    (2.0, 5.0),
];

// Eases toward the voice, a little quicker up than down, so bars glide instead of jumping.
fn settle(level: f32, target: f32) -> f32 {
    level + (target - level) * if target > level { 0.3 } else { 0.1 }
}

fn tick_wave() {
    WAVE.with(|wave| {
        let mut wave = wave.borrow_mut();
        let Some(wave) = wave.as_mut() else { return };
        let target = if wave.working {
            0.0
        } else {
            audio::take_level()
        };
        wave.level = settle(wave.level, target);
        let scale = scale_at(cursor());
        let pill = if wave.locked { 102.0 } else { 86.0 };
        let (width, height) = (pill * scale, PILL_HEIGHT * scale);
        let margin = MARGIN * scale;
        let mut canvas = Canvas::new(
            (width + margin * 2.0).ceil() as i32,
            (height + margin * 2.0).ceil() as i32,
        );
        draw::pill_body(&mut canvas, margin, margin, width, height, scale);
        let icon = 22.0 * scale;
        let art = Art {
            x: margin + 8.0 * scale,
            y: margin + (height - icon) / 2.0,
            size: icon,
        };
        art.hum(&mut canvas, wave.level * 1.4, wave.working);
        let max_height = height - 12.0 * scale;
        let min_height = 3.0 * scale;
        let bar = 3.0 * scale;
        let mut x = art.x + icon + 5.0 * scale;
        let still = reduce_motion();
        let time = seconds();
        // A gentle pulse in place while the text is worked out.
        let pulse = if still {
            0.5
        } else {
            (time * 3.0).sin().midpoint(1.0)
        };
        for (shape, (speed, offset)) in BAR_SHAPE.into_iter().zip(BAR_SWAY) {
            let (bar_height, alpha) = if wave.working {
                (
                    min_height + max_height * 0.3 * shape * pulse,
                    0.45 + 0.55 * pulse,
                )
            } else {
                let swing = if still {
                    1.0
                } else {
                    0.65 + 0.35 * (time * speed + offset).sin()
                };
                (
                    min_height + (max_height - min_height) * wave.level * shape * swing,
                    1.0,
                )
            };
            let y = margin + (height - bar_height) / 2.0;
            canvas.fill(
                (x, y, x + bar, y + bar_height),
                |_, _| draw::ACCENT,
                alpha,
                1.0,
                draw::round_rect(x, y, bar, bar_height, bar / 2.0),
            );
            x += bar + 2.0 * scale;
        }
        if wave.locked {
            draw_lock(&mut canvas, x + 3.0 * scale, margin + height / 2.0, scale);
        }
        let (px, py) = by_cursor(width, height, scale);
        wave.window
            .present_canvas(&canvas, (px - margin as i32, py - margin as i32), 1.0, &[]);
    });
}

// A small padlock whose body's top-left is at (`x`, `mid` - 1): hands-free, so Ctrl+Win can be let go.
fn draw_lock(canvas: &mut Canvas, x: f32, mid: f32, scale: f32) {
    let (width, height) = (9.0 * scale, 7.0 * scale);
    let top = mid - 1.0 * scale;
    canvas.fill(
        (x, top, x + width, top + height),
        |_, _| draw::INK,
        0.75,
        1.0,
        draw::round_rect(x, top, width, height, 1.5 * scale),
    );
    // The shackle: the top half of a ring sitting on the body, with short legs down into it.
    let centre = (x + width / 2.0, top - 1.5 * scale);
    let (radius, line) = (2.5 * scale, 1.5 * scale);
    canvas.fill(
        (
            centre.0 - radius - line,
            centre.1 - radius - line,
            centre.0 + radius + line,
            top + 1.0,
        ),
        |_, _| draw::INK,
        0.75,
        1.0,
        move |px, py| {
            if py <= centre.1 {
                ((px - centre.0).hypot(py - centre.1) - radius).abs() - line / 2.0
            } else {
                ((px - centre.0).abs() - radius).abs() - line / 2.0
            }
        },
    );
}

const COPIED_TEXT: &str = "snap! it's on your clipboard";
const FADE_IN: f32 = 0.16;
const VISIBLE_FOR: f32 = 1.4;
const FADE_OUT: f32 = 0.24;

/// After a screenshot: the scoop into the cursor when there's a shot to animate, then the pill.
pub fn show_copied() {
    let shot = LAST_SHOT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if shot.is_some_and(play_scoop) {
        after(600, show_copied_pill);
    } else {
        show_copied_pill();
    }
}

pub fn show_copied_pill() {
    show_copied_text(COPIED_TEXT);
}

/// The copied pill with its own words (Point & Tell's "Shot + note copied").
pub fn show_copied_text(text: &'static str) {
    audio::play(Sound::Copied);
    COPIED.with(|copied| {
        let mut copied = copied.borrow_mut();
        if copied.is_none() {
            *copied = Layered::new(false).map(|window| Copied {
                window,
                timer: None,
                shown: 0,
                shown_at: Instant::now(),
                text,
            });
        }
        let Some(copied) = copied.as_mut() else {
            return;
        };
        copied.shown = copied.shown.wrapping_add(1);
        copied.shown_at = Instant::now();
        copied.text = text;
        if copied.timer.is_none() {
            copied.timer = Some(every(FRAME_MS, tick_copied));
        }
    });
    tick_copied();
}

fn tick_copied() {
    COPIED.with(|copied| {
        let mut copied = copied.borrow_mut();
        let Some(copied) = copied.as_mut() else {
            return;
        };
        let age = copied.shown_at.elapsed().as_secs_f32();
        let opacity = if age < FADE_IN {
            age / FADE_IN
        } else if age < FADE_IN + VISIBLE_FOR {
            1.0
        } else {
            1.0 - (age - FADE_IN - VISIBLE_FOR) / FADE_OUT
        };
        if opacity <= 0.0 {
            if let Some(timer) = copied.timer.take() {
                cancel(timer);
            }
            copied.window.hide();
            return;
        }
        let scale = scale_at(cursor());
        let size = (13.0 * scale).round() as i32;
        let (text_width, text_height) = measure(copied.text, size);
        let icon = 22.0 * scale;
        let width = 6.0 * scale + icon + 6.0 * scale + text_width as f32 + 14.0 * scale;
        let height = PILL_HEIGHT * scale;
        let margin = MARGIN * scale;
        let mut canvas = Canvas::new(
            (width + margin * 2.0).ceil() as i32,
            (height + margin * 2.0).ceil() as i32,
        );
        draw::pill_body(&mut canvas, margin, margin, width, height, scale);
        // Snap winks once, a beat after popping in.
        let art = Art {
            x: margin + 6.0 * scale,
            y: margin + (height - icon) / 2.0,
            size: icon,
        };
        art.snap(&mut canvas, age > 0.35 && age < 0.65);
        let text = Text {
            content: copied.text.to_string(),
            x: (art.x + icon + 6.0 * scale).round() as i32,
            y: (margin + (height - text_height as f32) / 2.0).round() as i32,
            size,
            colour: draw::INK,
        };
        let (px, py) = by_cursor(width, height, scale);
        copied.window.present_canvas(
            &canvas,
            (px - margin as i32, py - margin as i32),
            opacity,
            &[text],
        );
    });
}

const SCOOP_SECONDS: f32 = 0.7;
// draw::PAPER as opaque BGRA bytes.
const PAPER_BGRA: [u8; 4] = [232, 241, 247, 255];
// Full-screen shots would mean redrawing millions of pixels a frame; they just get the pill.
const SCOOP_MAX_PIXELS: i64 = 4_000_000;

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

// Pop in slightly lifted, hold a beat, then shrink into the cursor tip (keyframes 0, .15, .4, 1).
fn scoop_frame(t: f32) -> (f32, f32) {
    if t < 0.15 {
        let k = ease(t / 0.15);
        (1.0 + 0.03 * k, k)
    } else if t < 0.4 {
        (1.03, 1.0)
    } else {
        let k = ease((t - 0.4) / 0.6);
        (1.03 + (0.06 - 1.03) * k, 1.0 - k)
    }
}

fn play_scoop(shot: Shot) -> bool {
    if reduce_motion()
        || shot.width < 8
        || shot.height < 8
        || i64::from(shot.width) * i64::from(shot.height) > SCOOP_MAX_PIXELS
    {
        return false;
    }
    let mouse = cursor();
    let tip = (
        mouse.x.clamp(shot.left, shot.left + shot.width) as f32,
        mouse.y.clamp(shot.top, shot.top + shot.height) as f32,
    );
    let border = (3.0 * scale_at(mouse)).round() as i32;
    let started = Instant::now();
    let played = SCOOP.with(|scoop| {
        let mut scoop = scoop.borrow_mut();
        if scoop.is_none() {
            *scoop = Layered::new(false).map(|window| Scoop {
                window,
                timer: None,
                played: 0,
            });
        }
        let scoop = scoop.as_mut()?;
        scoop.played = scoop.played.wrapping_add(1);
        if let Some(timer) = scoop.timer.take() {
            cancel(timer);
        }
        Some(scoop.played)
    });
    let Some(played) = played else { return false };
    let timer = every(FRAME_MS, move || {
        tick_scoop(&shot, tip, border, started, played);
    });
    SCOOP.with(|scoop| {
        if let Some(scoop) = scoop.borrow_mut().as_mut() {
            scoop.timer = Some(timer);
        }
    });
    true
}

fn tick_scoop(shot: &Shot, tip: (f32, f32), border: i32, started: Instant, played: u32) {
    SCOOP.with(|scoop| {
        let mut scoop = scoop.borrow_mut();
        let Some(scoop) = scoop.as_mut() else { return };
        if scoop.played != played {
            return;
        }
        let t = started.elapsed().as_secs_f32() / SCOOP_SECONDS;
        if t >= 1.0 {
            if let Some(timer) = scoop.timer.take() {
                cancel(timer);
            }
            scoop.window.hide();
            return;
        }
        let (scale, opacity) = scoop_frame(t);
        let x0 = tip.0 + (shot.left as f32 - tip.0) * scale;
        let y0 = tip.1 + (shot.top as f32 - tip.1) * scale;
        let (left, top) = (x0.floor() as i32, y0.floor() as i32);
        let width = ((shot.width as f32 * scale).ceil() as i32 + 1).max(1);
        let height = ((shot.height as f32 * scale).ceil() as i32 + 1).max(1);
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            let sy = ((top + y) as f32 + 0.5 - y0) / scale;
            if sy < 0.0 || sy >= shot.height as f32 {
                continue;
            }
            let sy = sy as i32;
            for x in 0..width {
                let sx = ((left + x) as f32 + 0.5 - x0) / scale;
                if sx < 0.0 || sx >= shot.width as f32 {
                    continue;
                }
                let sx = sx as i32;
                let out = ((y * width + x) * 4) as usize;
                let on_card_edge = shot.card
                    && (sx < border
                        || sy < border
                        || sx >= shot.width - border
                        || sy >= shot.height - border);
                if on_card_edge {
                    pixels[out..out + 4].copy_from_slice(&PAPER_BGRA);
                } else {
                    let at = ((sy * shot.width + sx) * 4) as usize;
                    pixels[out..out + 3].copy_from_slice(&shot.bgra[at..at + 3]);
                    pixels[out + 3] = 255;
                }
            }
        }
        scoop
            .window
            .present(&pixels, width, height, (left, top), opacity, &[]);
    });
}

/// "● Stop 0:12" just below the recorded area; clicking it ends the recording.
pub fn show_stop(area: RECT) {
    STOP.with(|stop| {
        let mut stop = stop.borrow_mut();
        if stop.is_none() {
            *stop = Layered::new(true).map(|window| Stop {
                window,
                timer: None,
                since: Instant::now(),
                area,
            });
        }
        let Some(stop) = stop.as_mut() else { return };
        STOP_HWND.store(stop.window.hwnd().0 as usize, Ordering::Release);
        stop.since = Instant::now();
        stop.area = area;
        if stop.timer.is_none() {
            stop.timer = Some(every(500, tick_stop));
        }
    });
    tick_stop();
}

pub fn hide_stop() {
    STOP.with(|stop| {
        if let Some(stop) = stop.borrow_mut().as_mut() {
            if let Some(timer) = stop.timer.take() {
                cancel(timer);
            }
            stop.window.hide();
        }
    });
}

pub fn stop_label(seconds: u64) -> String {
    format!("Stop {}:{:02}", seconds / 60, seconds % 60)
}

fn tick_stop() {
    STOP.with(|stop| {
        let mut stop = stop.borrow_mut();
        let Some(stop) = stop.as_mut() else { return };
        let corner = POINT {
            x: stop.area.right,
            y: stop.area.bottom,
        };
        let scale = scale_at(corner);
        let (width, height) = (104.0 * scale, PILL_HEIGHT * scale);
        let margin = MARGIN * scale;
        let mut canvas = Canvas::new(
            (width + margin * 2.0).ceil() as i32,
            (height + margin * 2.0).ceil() as i32,
        );
        draw::pill_body(&mut canvas, margin, margin, width, height, scale);
        let dot = 12.0 * scale;
        let (dx, dy) = (margin + 10.0 * scale, margin + (height - dot) / 2.0);
        canvas.solid(
            (dx, dy, dx + dot, dy + dot),
            draw::RED,
            draw::round_rect(dx, dy, dot, dot, 3.0 * scale),
        );
        let size = (13.0 * scale).round() as i32;
        let label = stop_label(stop.since.elapsed().as_secs());
        let (_, text_height) = measure(&label, size);
        let text = Text {
            content: label,
            x: (dx + dot + 8.0 * scale).round() as i32,
            y: (margin + (height - text_height as f32) / 2.0).round() as i32,
            size,
            colour: draw::INK,
        };
        let area = work_area(corner);
        let gap = CURSOR_GAP * scale;
        let mut x = stop.area.right as f32 - width;
        let mut y = stop.area.bottom as f32 + gap;
        if y + height > area.bottom as f32 {
            y = stop.area.top as f32 - gap - height;
        }
        if y < area.top as f32 {
            y = stop.area.bottom as f32 - gap - height;
        }
        x = x.clamp(
            area.left as f32,
            (area.right as f32 - width).max(area.left as f32),
        );
        stop.window.present_canvas(
            &canvas,
            ((x - margin) as i32, (y - margin) as i32),
            1.0,
            &[text],
        );
    });
}

#[cfg(test)]
mod tests {
    use super::{scoop_frame, stop_label};

    #[test]
    fn scoop_lifts_holds_then_shrinks_away() {
        assert_eq!(scoop_frame(0.0), (1.0, 0.0));
        assert_eq!(scoop_frame(0.3), (1.03, 1.0));
        let (scale, opacity) = scoop_frame(0.999);
        assert!(scale < 0.1 && opacity < 0.01);
    }

    #[test]
    fn stop_pill_counts_minutes_and_seconds() {
        assert_eq!(stop_label(0), "Stop 0:00");
        assert_eq!(stop_label(72), "Stop 1:12");
    }
}
