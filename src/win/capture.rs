//! Screenshots on Windows, plus reading a QR code or text from one and copying agent shots.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

use super::audio::{self, Sound};
use super::{after, clipboard, emit_text, init_thread, on_helper, overlay, select};

const READ_LIMIT_MS: u32 = 10_000;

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
            let png = clipboard::png(&shot.bgra, shot.width, shot.height)?;
            std::fs::write(path, png)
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
        "Windows can't read text in your languages yet. Add one with text recognition in Settings › Time & language › Language & region.".to_string()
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

/// One clipboard item holding the picture and its path: image-aware apps take the picture, terminals the path.
pub fn copy_shot(path: &Path) {
    let copied = std::fs::read(path)
        .map_err(|_| "The screenshot file went missing before it could be copied.".to_string())
        .and_then(|png| {
            let image = decode(path)?;
            let bgra: Vec<u8> = image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[2], p[1], p[0], 255])
                .collect();
            clipboard::set_agent_shot(&bgra, image.width as i32, image.height as i32, png, path)
        });
    match copied {
        Ok(()) => overlay::show_copied(),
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
        assert_eq!(&big.rgba[..8], &[1, 2, 3, 255, 1, 2, 3, 255]);
        assert_eq!(&big.rgba[24..], &[9, 9, 9, 255]);
    }
}
