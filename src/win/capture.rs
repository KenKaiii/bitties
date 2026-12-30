//! Screenshots on Windows, plus reading a QR code or text from one and copying agent shots.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::audio::{self, Sound};
use super::{after, clipboard, emit_text, init_thread, on_helper, overlay, select};

const READ_LIMIT_MS: u32 = 10_000;
// Point & Tell: how long after an agent shot a dictated note still rides along with it.
const NOTE_WINDOW: Duration = Duration::from_secs(30);

struct AgentShot {
    path: PathBuf,
    sequence: u32,
    front: u32,
    at: Instant,
}

thread_local! {
    static LAST_AGENT_SHOT: RefCell<Option<AgentShot>> = const { RefCell::new(None) };
}

fn front_pid() -> u32 {
    let mut pid = 0u32;
    // SAFETY: plain queries about the foreground window; the pid is written into a local.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&raw mut pid));
    }
    pid
}

/// Lets the user pick an area or window; copies it, or saves a PNG to `save_to`. False if cancelled.
pub fn take_screenshot(
    window_mode: bool,
    save_to: Option<&Path>,
    on_open: impl FnOnce(),
) -> Result<bool, String> {
    let Some(shot) = select::shot(window_mode, on_open)? else {
        overlay::forget_shot();
        return Ok(false);
    };
    match save_to {
        Some(path) => {
            use std::io::Write;
            let png = clipboard::png(&shot.bgra, shot.width, shot.height)?;
            std::fs::File::create_new(path)
                .and_then(|mut file| file.write_all(&png))
                .map_err(|err| format!("Couldn't save the screenshot: {err}"))?;
        }
        None => clipboard::set_image(&shot.bgra, shot.width, shot.height)?,
    }
    overlay::remember_shot(shot);
    Ok(true)
}

struct Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

fn decode(path: &Path) -> Result<Image, String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .map_err(|err| err.to_string())?;
    let mut buffer = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("The screenshot is too big.")?
    ];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|err| err.to_string())?;
    buffer.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buffer,
        png::ColorType::Rgb => buffer
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        _ => return Err("Unexpected screenshot format.".to_string()),
    };
    Ok(Image {
        width: info.width,
        height: info.height,
        rgba,
    })
}

fn qr_code(image: &Image) -> Option<String> {
    let width = image.width as usize;
    let mut prepared =
        rqrr::PreparedImage::prepare_from_greyscale(width, image.height as usize, |x, y| {
            let at = (y * width + x) * 4;
            let p = &image.rgba[at..at + 3];
            ((u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000) as u8
        });
    prepared
        .detect_grids()
        .into_iter()
        .filter_map(|grid| grid.decode().ok())
        .map(|(_, content)| content)
        .find(|content| !content.is_empty())
}

// Windows' OCR reads small text better a little larger.
fn upscale(image: &Image, factor: u32) -> Image {
    let (width, height) = (image.width * factor, image.height * factor);
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let at = (((y / factor) * image.width + x / factor) * 4) as usize;
            rgba.extend_from_slice(&image.rgba[at..at + 4]);
        }
    }
    Image {
        width,
        height,
        rgba,
    }
}

fn ocr(image: &Image) -> Result<String, String> {
    let max = OcrEngine::MaxImageDimension().unwrap_or(10_000);
    if image.width > max || image.height > max {
        return Err("That area is too big to read. Try a smaller one.".to_string());
    }
    let scaled;
    let image = if image.width * 2 <= max
        && image.height * 2 <= max
        && image.width * image.height < 1_000_000
    {
        scaled = upscale(image, 2);
        &scaled
    } else {
        image
    };
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| {
        "Add a language with text recognition in Settings › Language & region.".to_string()
    })?;
    let bgra: Vec<u8> = image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[2], p[1], p[0], 255])
        .collect();
    let read = || -> windows::core::Result<String> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let buffer = writer.DetachBuffer()?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            image.width as i32,
            image.height as i32,
            BitmapAlphaMode::Premultiplied,
        )?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        let lines = result.Lines()?;
        let mut text = Vec::new();
        for index in 0..lines.Size()? {
            text.push(lines.GetAt(index)?.Text()?.to_string());
        }
        Ok(text.join("\n"))
    };
    read()
        .map(|text| text.trim().to_string())
        .map_err(|err| format!("Couldn't read the text: {err}"))
}

fn read(path: &Path) -> Result<String, String> {
    let image = decode(path).map_err(|err| format!("Couldn't open the screenshot: {err}"))?;
    if let Some(payload) = qr_code(&image) {
        return Ok(payload);
    }
    ocr(&image)
}

/// Reads a QR code's payload, or else the text, from a screenshot; deletes the file afterwards.
pub fn recognize(path: PathBuf) {
    // OCR can't be cancelled mid-read, so a slow read reports an error and its late result is dropped.
    let done = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::clone(&done);
    after(READ_LIMIT_MS, move || {
        if !timed_out.swap(true, Ordering::AcqRel) {
            overlay::forget_shot();
            audio::play(Sound::Soft);
            emit_text(
                "capture-error",
                "Reading the text took too long. Try a smaller area.",
            );
        }
    });
    thread::spawn(move || {
        init_thread(false);
        let result = read(&path);
        let _ = std::fs::remove_file(&path);
        on_helper(move || {
            if done.swap(true, Ordering::AcqRel) {
                return;
            }
            match result {
                Ok(text) if !text.is_empty() => match clipboard::set_text(&text) {
                    Ok(()) => {
                        overlay::show_copied();
                        emit_text("text-copied", &text);
                    }
                    Err(err) => emit_text("capture-error", &err),
                },
                Ok(_) => {
                    overlay::forget_shot();
                    audio::play(Sound::Soft);
                    emit_text("text-empty", "No text found.");
                }
                Err(err) => {
                    overlay::forget_shot();
                    audio::play(Sound::Soft);
                    emit_text("capture-error", &err);
                }
            }
        });
    });
}

// The picture and `text` (the path, or path and note) on the clipboard as one item.
fn put_agent_shot(path: &Path, text: &str) -> Result<(), String> {
    let png = std::fs::read(path).map_err(|_| "The screenshot file went missing.".to_string())?;
    let image = decode(path)?;
    let bgra: Vec<u8> = image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[2], p[1], p[0], 255])
        .collect();
    clipboard::set_agent_shot(
        &bgra,
        image.width as i32,
        image.height as i32,
        png,
        path,
        text,
    )
}

/// Point & Tell: true when `note` was added to the agent shot still on the clipboard.
/// Only within 30 s, with nothing copied since and the same app in front; otherwise the
/// dictation pastes as usual (say, after the shot was already pasted into a terminal).
pub fn attach_note(note: &str) -> bool {
    let Some(shot) = LAST_AGENT_SHOT.with(|last| last.borrow_mut().take()) else {
        return false;
    };
    let current = shot.at.elapsed() < NOTE_WINDOW
        && clipboard::sequence() == shot.sequence
        && front_pid() == shot.front;
    let text = format!("{} {note}", shot.path.display());
    current && put_agent_shot(&shot.path, &text).is_ok()
}

/// One clipboard item holding the picture and its path: image-aware apps take the picture, terminals the path.
pub fn copy_shot(path: &Path) {
    let copied = put_agent_shot(path, &path.display().to_string());
    match copied {
        Ok(()) => {
            LAST_AGENT_SHOT.with(|last| {
                *last.borrow_mut() = Some(AgentShot {
                    path: path.to_path_buf(),
                    sequence: clipboard::sequence(),
                    front: front_pid(),
                    at: Instant::now(),
                });
            });
            overlay::show_copied();
        }
        Err(err) => {
            audio::play(Sound::Soft);
            emit_text("capture-error", &err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Image, upscale};

    #[test]
    fn upscaling_repeats_each_pixel() {
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 255, 9, 9, 9, 255],
        };
        let big = upscale(&image, 2);
        assert_eq!((big.width, big.height), (4, 2));
        let row = [1, 2, 3, 255, 1, 2, 3, 255, 9, 9, 9, 255, 9, 9, 9, 255];
        assert_eq!(big.rgba, row.repeat(2));
    }
}
