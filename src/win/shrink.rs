//! Image work through `Windows.Graphics.Imaging`: shrinking copied images, and converting files
//! (Utilities › Convert). Pixels are handled on worker threads; the clipboard only on the helper thread.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows::Foundation::{PropertyType, PropertyValue};
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapInterpolationMode, BitmapPixelFormat,
    BitmapPropertySet, BitmapTransform, BitmapTypedValue, ColorManagementMode, ExifOrientationMode,
};
use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
use windows::core::{GUID, HSTRING};

use super::{clipboard, emit_text, history, init_thread, on_helper};
use crate::shrink::{Format, Plan};

static ENABLED: AtomicBool = AtomicBool::new(false);
const JPEG_QUALITY: f32 = 0.85;

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Release);
    clipboard::watch_images(on);
}

/// Top-down, straight-alpha BGRA.
pub struct Pixels {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoder {
    Png,
    Jpeg,
    Bmp,
    Tiff,
    Gif,
}

impl Encoder {
    fn id(self) -> windows::core::Result<GUID> {
        match self {
            Encoder::Png => BitmapEncoder::PngEncoderId(),
            Encoder::Jpeg => BitmapEncoder::JpegEncoderId(),
            Encoder::Bmp => BitmapEncoder::BmpEncoderId(),
            Encoder::Tiff => BitmapEncoder::TiffEncoderId(),
            Encoder::Gif => BitmapEncoder::GifEncoderId(),
        }
    }

    fn keeps_alpha(self) -> bool {
        matches!(self, Encoder::Png | Encoder::Tiff | Encoder::Gif)
    }
}

fn stream_from(bytes: &[u8]) -> windows::core::Result<InMemoryRandomAccessStream> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    Ok(stream)
}

fn bytes_of(stream: &InMemoryRandomAccessStream) -> windows::core::Result<Vec<u8>> {
    let size = u32::try_from(stream.Size()?).map_err(|_| windows::core::Error::empty())?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.join()?;
    let mut out = vec![0; size as usize];
    reader.ReadBytes(&mut out)?;
    Ok(out)
}

/// Any image Windows can read, upright, optionally scaled to `size` (width, height as shown).
pub fn decode(bytes: &[u8], size: Option<(u32, u32)>) -> windows::core::Result<Pixels> {
    let stream = stream_from(bytes)?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    let (mut width, mut height) = (
        decoder.OrientedPixelWidth()?,
        decoder.OrientedPixelHeight()?,
    );
    let transform = BitmapTransform::new()?;
    if let Some((want_width, want_height)) = size {
        // Scaling happens before the photo's own rotation, so a sideways photo scales the other way round.
        let sideways = width != decoder.PixelWidth()?;
        let (raw_width, raw_height) = if sideways {
            (want_height, want_width)
        } else {
            (want_width, want_height)
        };
        transform.SetScaledWidth(raw_width)?;
        transform.SetScaledHeight(raw_height)?;
        transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
        (width, height) = (want_width, want_height);
    }
    let data = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Straight,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )?
        .join()?;
    let bgra = data.DetachPixelData()?.to_vec();
    if bgra.len() != width as usize * height as usize * 4 {
        return Err(windows::core::Error::empty());
    }
    Ok(Pixels {
        bgra,
        width,
        height,
    })
}

pub fn encode(pixels: &Pixels, encoder: Encoder) -> windows::core::Result<Vec<u8>> {
    let stream = InMemoryRandomAccessStream::new()?;
    let id = encoder.id()?;
    let bitmap_encoder = if encoder == Encoder::Jpeg {
        let options = BitmapPropertySet::new()?;
        let quality = BitmapTypedValue::Create(
            &PropertyValue::CreateSingle(JPEG_QUALITY)?,
            PropertyType::Single,
        )?;
        options.Insert(&HSTRING::from("ImageQuality"), &quality)?;
        BitmapEncoder::CreateWithEncodingOptionsAsync(id, &stream, &options)?.join()?
    } else {
        BitmapEncoder::CreateAsync(id, &stream)?.join()?
    };
    // Formats without transparency get it flattened onto white rather than black.
    let flattened;
    let (bgra, alpha) = if encoder.keeps_alpha() {
        (&pixels.bgra, BitmapAlphaMode::Straight)
    } else {
        flattened = crate::shrink::on_white(&pixels.bgra);
        (&flattened, BitmapAlphaMode::Ignore)
    };
    bitmap_encoder.SetPixelData(
        BitmapPixelFormat::Bgra8,
        alpha,
        pixels.width,
        pixels.height,
        96.0,
        96.0,
        bgra,
    )?;
    bitmap_encoder.FlushAsync()?.join()?;
    bytes_of(&stream)
}

struct Shrunk {
    pixels: Pixels,
    png: Vec<u8>,
    // Only when it's smaller than the PNG.
    jpeg: Option<Vec<u8>>,
    before: usize,
    after: usize,
}

fn shrink(source: &[u8], plan: Plan) -> windows::core::Result<Option<Shrunk>> {
    let pixels = decode(source, Some((plan.width, plan.height)))?;
    let png = encode(&pixels, Encoder::Png)?;
    let jpeg = match plan.format {
        Format::Jpeg => Some(encode(&pixels, Encoder::Jpeg)?).filter(|jpeg| jpeg.len() < png.len()),
        Format::Png => None,
    };
    let after = jpeg.as_ref().map_or(png.len(), Vec::len);
    Ok(
        crate::shrink::worth_keeping(source.len(), after).then_some(Shrunk {
            pixels,
            png,
            jpeg,
            before: source.len(),
            after,
        }),
    )
}

/// Rust's answer to `image-copied`; dropped if something newer was copied meanwhile.
pub fn apply(count: u32, plan: Plan) {
    if !ENABLED.load(Ordering::Acquire) || clipboard::sequence() != count {
        return;
    }
    let Some(source) = clipboard::image_source() else {
        return;
    };
    thread::spawn(move || {
        init_thread(false);
        let shrunk = match shrink(&source, plan) {
            Ok(Some(shrunk)) => shrunk,
            Ok(None) => return,
            Err(err) => {
                eprintln!("[bitties] couldn't shrink the copied image: {err}");
                return;
            }
        };
        on_helper(move || {
            if clipboard::sequence() != count {
                return;
            }
            history::forget(count);
            let written = clipboard::set_shrunk_image(
                &shrunk.pixels.bgra,
                shrunk.pixels.width,
                shrunk.pixels.height,
                shrunk.png,
                shrunk.jpeg,
            );
            if written.is_ok() {
                emit_text(
                    "image-shrunk",
                    &format!("{} {}", shrunk.before, shrunk.after),
                );
            }
        });
    });
}

static CONVERTING: AtomicBool = AtomicBool::new(false);

fn encoder_for(id: &str) -> Option<Encoder> {
    Some(match id {
        "png" => Encoder::Png,
        "jpeg" => Encoder::Jpeg,
        "bmp" => Encoder::Bmp,
        "tiff" => Encoder::Tiff,
        "gif" => Encoder::Gif,
        _ => return None,
    })
}

fn convert_file(encoder: Encoder, input: &Path, output: &Path) -> Result<(), String> {
    let bytes = std::fs::read(input).map_err(|err| format!("Couldn't read that image: {err}"))?;
    let pixels = decode(&bytes, None).map_err(|_| "Couldn't read that image.".to_string())?;
    let written =
        encode(&pixels, encoder).map_err(|err| format!("Couldn't convert that image: {err}"))?;
    let name = output
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    // create_new: never replaces a file, even one that appeared after Rust picked the name.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|err| format!("Couldn't save {name}: {err}"))?;
    if let Err(err) = file.write_all(&written) {
        drop(file);
        let _ = std::fs::remove_file(output);
        return Err(format!("Couldn't save {name}: {err}"));
    }
    Ok(())
}

/// Utilities › Convert for images; Rust picks a free path next to the original.
pub fn convert(id: &str, input: PathBuf, output: PathBuf) {
    let Some(encoder) = encoder_for(id) else {
        emit_text("convert-error", "Windows can only convert images.");
        return;
    };
    if CONVERTING.swap(true, Ordering::AcqRel) {
        emit_text("convert-error", "Already converting a file.");
        return;
    }
    thread::spawn(move || {
        init_thread(false);
        let result = convert_file(encoder, &input, &output);
        CONVERTING.store(false, Ordering::Release);
        match result {
            Ok(()) => emit_text("convert-done", &output.display().to_string()),
            Err(err) => emit_text("convert-error", &err),
        }
    });
}
