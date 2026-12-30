//! The Windows clipboard: text, images, files, the link watcher and paste as plain text.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, EnumClipboardFormats,
    GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_V};
use windows::core::PCWSTR;

use super::audio::{self, Sound};
use super::{after, emit, emit_text, helper_hwnd, history, keyboard, wide};

// Sequence number after Bitties' own latest write; the link watcher leaves those alone.
static OWN_SEQUENCE: AtomicU32 = AtomicU32::new(0);
// Bitties' short-lived swaps (paste as plain text), which clipboard history skips.
static TRANSIENT: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static LINKS: AtomicBool = AtomicBool::new(false);
static IMAGES: AtomicBool = AtomicBool::new(false);
static HISTORY: AtomicBool = AtomicBool::new(false);
static LISTENING: AtomicBool = AtomicBool::new(false);
const MAX_LINK: usize = 8192;
const RESTORE_AFTER_MS: u32 = 500;
const RELEASE_TIMEOUT_MS: u128 = 1000;

fn format(name: &str) -> u32 {
    let name = wide(name);
    // SAFETY: `name` is NUL-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
}

struct Open;

impl Open {
    // Another app may hold the clipboard for a moment; try for about a tenth of a second.
    fn new() -> Result<Open, String> {
        let owner = helper_hwnd();
        for _ in 0..10 {
            // SAFETY: opens the clipboard for the helper's window; `Drop` closes it.
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Open);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err("Another app is using the clipboard. Try again.".to_string())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: closes the clipboard this value opened.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub(crate) fn sequence() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetClipboardSequenceNumber() }
}

fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
    // SAFETY: a movable global block sized for `bytes`, filled while locked; the clipboard
    // owns it once SetClipboardData succeeds, and it's freed here if that fails.
    unsafe {
        let block =
            GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(|err| err.to_string())?;
        let target = GlobalLock(block);
        if target.is_null() {
            let _ = GlobalFree(Some(block));
            return Err("Couldn't copy to the clipboard.".to_string());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(block);
        if SetClipboardData(format, Some(HANDLE(block.0))).is_err() {
            let _ = GlobalFree(Some(block));
            return Err("Couldn't copy to the clipboard.".to_string());
        }
    }
    Ok(())
}

/// Replaces the clipboard with these formats in one go.
pub fn write(items: &[(u32, Vec<u8>)]) -> Result<(), String> {
    write_open(&Open::new()?, items).map(|_| ())
}

fn write_open(_open: &Open, items: &[(u32, Vec<u8>)]) -> Result<u32, String> {
    // SAFETY: the clipboard is open (and owned by the helper window) for this call.
    unsafe { EmptyClipboard() }.map_err(|err| format!("Couldn't copy to the clipboard: {err}"))?;
    for (format, bytes) in items {
        put(*format, bytes)?;
    }
    let count = sequence();
    OWN_SEQUENCE.store(count, Ordering::Release);
    Ok(count)
}

fn utf16_bytes(text: &str) -> Vec<u8> {
    wide(text)
        .iter()
        .flat_map(|unit| unit.to_le_bytes())
        .collect()
}

pub fn set_text(text: &str) -> Result<(), String> {
    write(&[(CF_UNICODETEXT.0.into(), utf16_bytes(text))])
}

fn write_transient(open: &Open, items: &[(u32, Vec<u8>)]) -> Result<u32, String> {
    let count = write_open(open, items)?;
    let mut transient = TRANSIENT.lock().unwrap_or_else(PoisonError::into_inner);
    transient.push(count);
    let extra = transient.len().saturating_sub(16);
    transient.drain(..extra);
    Ok(count)
}

fn take_transient(count: u32) -> bool {
    let mut transient = TRANSIENT.lock().unwrap_or_else(PoisonError::into_inner);
    let found = transient.iter().position(|&seen| seen == count);
    found.map(|at| transient.remove(at)).is_some()
}

/// A history item back on the clipboard: its text, its picture, or both.
pub fn set_text_and_picture(text: Option<&str>, dib: Option<Vec<u8>>) -> Result<(), String> {
    let mut items = Vec::new();
    if let Some(text) = text {
        items.push((CF_UNICODETEXT.0.into(), utf16_bytes(text)));
    }
    if let Some(dib) = dib {
        items.push((CF_DIB.0.into(), dib));
    }
    write(&items)
}

// Publish exclusion flags before the text so a failed flag write never exposes a key.
pub fn set_secret_text(text: &str) -> Result<(), String> {
    write(&[
        (
            format("ExcludeClipboardContentFromMonitorProcessing"),
            vec![0],
        ),
        (
            format("CanIncludeInClipboardHistory"),
            0u32.to_le_bytes().to_vec(),
        ),
        (
            format("CanUploadToCloudClipboard"),
            0u32.to_le_bytes().to_vec(),
        ),
        (CF_UNICODETEXT.0.into(), utf16_bytes(text)),
    ])
}

/// A packed bottom-up 32-bit DIB of top-down BGRA pixels.
pub fn dib(bgra: &[u8], width: i32, height: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(40 + bgra.len());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    let row = (width * 4) as usize;
    for line in bgra.chunks_exact(row).rev() {
        for pixel in line.as_chunks::<4>().0 {
            out.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    out
}

/// PNG of top-down BGRA pixels.
pub fn png(bgra: &[u8], width: i32, height: i32) -> Result<Vec<u8>, String> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for pixel in bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|err| format!("Couldn't save the screenshot: {err}"))?;
    writer
        .write_image_data(&rgba)
        .map_err(|err| format!("Couldn't save the screenshot: {err}"))?;
    writer
        .finish()
        .map_err(|err| format!("Couldn't save the screenshot: {err}"))?;
    Ok(out)
}

/// A file list, as Explorer copies files.
pub fn drop_files(paths: &[&std::path::Path]) -> Vec<u8> {
    // DROPFILES: offset of the list, a point, "non-client" and "wide" flags.
    let mut out = Vec::new();
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&[0; 12]);
    out.extend_from_slice(&1u32.to_le_bytes());
    for path in paths {
        out.extend(utf16_bytes(&path.display().to_string()));
    }
    out.extend_from_slice(&[0, 0]);
    out
}

pub fn set_image(bgra: &[u8], width: i32, height: i32) -> Result<(), String> {
    write(&[
        (CF_DIB.0.into(), dib(bgra, width, height)),
        (format("PNG"), png(bgra, width, height)?),
    ])
}

/// One clipboard item with the picture and its path: image-aware apps take the picture, terminals
/// the text (the path, plus a Point & Tell note).
pub fn set_agent_shot(
    bgra: &[u8],
    width: i32,
    height: i32,
    png_bytes: Vec<u8>,
    path: &std::path::Path,
    text: &str,
) -> Result<(), String> {
    write(&[
        (CF_DIB.0.into(), dib(bgra, width, height)),
        (format("PNG"), png_bytes),
        (CF_UNICODETEXT.0.into(), utf16_bytes(text)),
        (CF_HDROP.0.into(), drop_files(&[path])),
    ])
}

pub fn set_file(path: &std::path::Path) -> Result<(), String> {
    write(&[(CF_HDROP.0.into(), drop_files(&[path]))])
}

fn read(format: u32) -> Option<Vec<u8>> {
    // SAFETY: called with the clipboard open; the handle stays owned by the clipboard and is
    // only read while locked, never past its GlobalSize.
    unsafe {
        let handle = GetClipboardData(format).ok()?;
        let block = HGLOBAL(handle.0);
        let size = GlobalSize(block);
        let data = GlobalLock(block);
        if data.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(block);
        Some(bytes)
    }
}

fn text_from(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn text() -> Option<String> {
    let open = Open::new().ok()?;
    if concealed(&open) {
        return None;
    }
    read(CF_UNICODETEXT.0.into()).map(|bytes| text_from(&bytes))
}

/// Text and picture of a fresh copy for clipboard history; file copies are left out.
pub fn text_and_picture() -> Option<(Option<String>, Option<Vec<u8>>)> {
    // SAFETY: a format query with no pointers.
    if unsafe { IsClipboardFormatAvailable(CF_HDROP.0.into()) }.is_ok() {
        return None;
    }
    let open = Open::new().ok()?;
    if concealed(&open) {
        return None;
    }
    let text = read(CF_UNICODETEXT.0.into()).map(|bytes| text_from(&bytes));
    Some((text, read(CF_DIB.0.into())))
}

/// The clipboard's picture as a packed DIB; Windows makes one from any bitmap copy.
pub fn dib_image() -> Option<Vec<u8>> {
    let _open = Open::new().ok()?;
    read(CF_DIB.0.into())
}

pub fn set_dib(dib: Vec<u8>) -> Result<(), String> {
    write(&[(CF_DIB.0.into(), dib)])
}

// Formats that aren't plain memory blocks (bitmaps, metafiles, palettes, owner display);
// Windows makes the bitmap and text variants again from the ones kept.
fn restorable(format: u32) -> bool {
    !matches!(format, 2 | 3 | 9 | 14 | 0x80 | 0x82 | 0x83 | 0x8E)
}

fn snapshot(_open: &Open) -> Vec<(u32, Vec<u8>)> {
    let mut saved = Vec::new();
    let mut format = 0;
    loop {
        // SAFETY: enumerates formats while the clipboard is open.
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        if restorable(format)
            && let Some(bytes) = read(format)
        {
            saved.push((format, bytes));
        }
    }
    saved
}

/// Copies password managers and Bitties' Keys mark as private; those are never read.
fn concealed(_open: &Open) -> bool {
    super::clipboard_privacy::protected(
        |name| {
            let id = format(name);
            // SAFETY: a format query with no pointers.
            id == 0 || unsafe { IsClipboardFormatAvailable(id) }.is_ok()
        },
        |name| read(format(name)),
    )
}

/// Only an http(s) link on its own, as the Mac's link watcher accepts.
pub fn link_candidate(text: &str) -> Option<&str> {
    let link = text.trim();
    let lower = link
        .get(..8)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let web = lower.starts_with("https://") || lower.starts_with("http://");
    (web && link.len() <= MAX_LINK && !link.chars().any(char::is_whitespace)).then_some(link)
}

pub fn watch_links(on: bool) {
    LINKS.store(on, Ordering::Release);
    listen();
}

pub fn watch_images(on: bool) {
    IMAGES.store(on, Ordering::Release);
    listen();
}

pub fn watch_history(on: bool) {
    HISTORY.store(on, Ordering::Release);
    listen();
}

// The listener stays registered while "Clean copied links", "Shrink copied images" or clipboard history is on.
fn listen() {
    let Some(hwnd) = helper_hwnd() else { return };
    let on = LINKS.load(Ordering::Acquire)
        || IMAGES.load(Ordering::Acquire)
        || HISTORY.load(Ordering::Acquire);
    if LISTENING.swap(on, Ordering::AcqRel) == on {
        return;
    }
    // SAFETY: (un)registers the helper's own window for WM_CLIPBOARDUPDATE.
    unsafe {
        let _ = if on {
            AddClipboardFormatListener(hwnd)
        } else {
            RemoveClipboardFormatListener(hwnd)
        };
    }
}

/// `WM_CLIPBOARDUPDATE`: fresh copies go to clipboard history, a lone image to Rust's shrinker and
/// a single link to Rust's link cleaner.
pub fn on_update() {
    let count = sequence();
    if take_transient(count) || !Open::new().is_ok_and(|open| !concealed(&open)) {
        return;
    }
    if HISTORY.load(Ordering::Acquire) {
        history::record(count);
    }
    if count == OWN_SEQUENCE.load(Ordering::Acquire) {
        return;
    }
    if IMAGES.load(Ordering::Acquire)
        && let Some((width, height, alpha)) = lone_image()
    {
        emit_text(
            "image-copied",
            &format!("{count} {width} {height} {}", u8::from(alpha)),
        );
        return;
    }
    if !LINKS.load(Ordering::Acquire) {
        return;
    }
    let Some(text) = text() else { return };
    if let Some(link) = link_candidate(&text) {
        emit_text("link-copied", &format!("{count} {link}"));
    }
}

// Only bitmap formats (Windows adds the bitmap variants of a DIB itself), so nothing else is lost.
fn lone_image() -> Option<(u32, u32, bool)> {
    let png = format("PNG");
    let _open = Open::new().ok()?;
    let mut has_dib = false;
    let mut has_png = false;
    let mut next = 0;
    loop {
        // SAFETY: enumerates formats while the clipboard is open.
        next = unsafe { EnumClipboardFormats(next) };
        match next {
            0 => break,
            8 => has_dib = true,
            2 | 17 => {}
            other if other == png => has_png = true,
            _ => return None,
        }
    }
    if has_png {
        return crate::shrink::png_info(&read(png)?);
    }
    if !has_dib {
        return None;
    }
    // Only the header is needed, but GetClipboardData hands over the whole block.
    let (width, height) = crate::shrink::dib_size(&read(CF_DIB.0.into())?)?;
    Some((width, height, false))
}

/// The copied picture as a file an image decoder reads: the PNG when there is one, else the DIB as a BMP.
pub fn image_source() -> Option<Vec<u8>> {
    let png = format("PNG");
    let _open = Open::new().ok()?;
    read(png).or_else(|| crate::shrink::bmp_file(&read(CF_DIB.0.into())?))
}

/// A shrunk picture: a DIB for most apps, the PNG and (when smaller) a JPEG for those that take them.
pub fn set_shrunk_image(
    bgra: &[u8],
    width: u32,
    height: u32,
    png_bytes: Vec<u8>,
    jpeg: Option<Vec<u8>>,
) -> Result<(), String> {
    let (width, height) = (
        i32::try_from(width).map_err(|err| err.to_string())?,
        i32::try_from(height).map_err(|err| err.to_string())?,
    );
    let mut items = vec![
        (CF_DIB.0.into(), dib(bgra, width, height)),
        (format("PNG"), png_bytes),
    ];
    if let Some(jpeg) = jpeg {
        items.push((format("JFIF"), jpeg));
    }
    write(&items)
}

/// Skipped when something else was copied while Rust was cleaning.
pub fn replace_link(count: u32, link: &str) {
    if sequence() == count {
        history::forget(count);
        let _ = set_text(link);
    }
}

/// Sends Ctrl+V once Shift, Alt and Win are let go (they'd turn it into another shortcut).
pub fn paste_when_released(done: impl FnOnce(bool) + 'static) {
    wait_then_paste(Instant::now(), sequence(), Box::new(done));
}

fn wait_then_paste(start: Instant, expected: u32, done: Box<dyn FnOnce(bool)>) {
    if keyboard::modifiers_held() && start.elapsed().as_millis() < RELEASE_TIMEOUT_MS {
        after(20, move || wait_then_paste(start, expected, done));
        return;
    }
    done(sequence() == expected && keyboard::send_keys(Some(VK_CONTROL), VK_V));
}

type Snapshot = Vec<(u32, Vec<u8>)>;

fn swap_plain() -> Result<(u32, Snapshot), String> {
    // Check markers and replace text under the same clipboard lock.
    let open = Open::new()?;
    if concealed(&open) {
        return Err("Protected copy. Use regular paste instead.".into());
    }
    let saved = snapshot(&open);
    let plain = saved
        .iter()
        .find(|(id, _)| *id == u32::from(CF_UNICODETEXT.0))
        .ok_or("There's no text on the clipboard to paste.")?;
    let count = write_transient(&open, std::slice::from_ref(plain)).inspect_err(|_| {
        let _ = write_transient(&open, &saved);
    })?;
    Ok((count, saved))
}

fn restore_plain(ours: u32, saved: &[(u32, Vec<u8>)]) {
    let restored = Open::new().and_then(|open| {
        if sequence() == ours {
            write_transient(&open, saved)?;
        }
        Ok(())
    });
    if restored.is_err() {
        emit_text("plain-error", "Couldn't restore clipboard formatting.");
    }
}

pub fn paste_plain() {
    let (ours, saved) = match swap_plain() {
        Ok(swap) => swap,
        Err(err) => {
            audio::play(Sound::Soft);
            emit_text("plain-error", &err);
            return;
        }
    };
    wait_then_paste(
        Instant::now(),
        ours,
        Box::new(move |pasted| {
            if pasted {
                emit("plain-pasted");
                after(RESTORE_AFTER_MS, move || restore_plain(ours, &saved));
            } else {
                restore_plain(ours, &saved);
                emit_text("plain-error", "Couldn't paste. Try regular paste instead.");
            }
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::{dib, drop_files, link_candidate, text_from, utf16_bytes};

    #[test]
    fn only_lone_web_links_are_cleaned() {
        assert_eq!(
            link_candidate("  https://a.example/x?utm_source=y \n"),
            Some("https://a.example/x?utm_source=y")
        );
        assert_eq!(link_candidate("HTTP://A.EXAMPLE"), Some("HTTP://A.EXAMPLE"));
        assert_eq!(link_candidate("see https://a.example"), None);
        assert_eq!(link_candidate("ftp://a.example"), None);
        assert_eq!(
            link_candidate(&format!("https://a.example/{}", "x".repeat(9000))),
            None
        );
    }

    #[test]
    fn text_round_trips_through_utf16() {
        assert_eq!(text_from(&utf16_bytes("héllo ✓")), "héllo ✓");
    }

    #[test]
    fn dib_is_bottom_up_and_opaque() {
        // Two rows: top red, bottom blue (BGRA).
        let pixels = [0, 0, 255, 0, 255, 0, 0, 0];
        let packed = dib(&pixels, 1, 2);
        assert_eq!(packed.len(), 40 + 8);
        assert_eq!(&packed[40..44], &[255, 0, 0, 255], "bottom row first");
        assert_eq!(&packed[44..48], &[0, 0, 255, 255]);
    }

    #[test]
    fn file_lists_end_with_two_nuls() {
        let list = drop_files(&[std::path::Path::new("C:\\a.mp4")]);
        assert_eq!(&list[..4], &[20, 0, 0, 0]);
        assert_eq!(&list[list.len() - 4..], &[0, 0, 0, 0]);
    }
}
