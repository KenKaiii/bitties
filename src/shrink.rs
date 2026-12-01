//! Shrink copied images: how big to make them and in which format. The helpers do the pixels.

/// Longest side kept; a Retina screenshot of a full HD area comes out at half its pixel size.
pub const MAX_SIDE: u32 = 1920;
// Bigger than this is left alone rather than decoded whole into memory.
const MAX_PIXELS: u64 = 200_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
}

impl Format {
    pub fn id(self) -> &'static str {
        match self {
            Format::Jpeg => "jpeg",
            Format::Png => "png",
        }
    }

    pub fn from_id(id: &str) -> Option<Format> {
        match id {
            "jpeg" => Some(Format::Jpeg),
            "png" => Some(Format::Png),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub width: u32,
    pub height: u32,
    pub format: Format,
}

/// Size within `max_side` on the long side, keeping the aspect ratio; never upscales.
pub fn fit(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= max_side || long == 0 {
        return (width, height);
    }
    let scale = |side: u32| {
        let scaled =
            (u64::from(side) * u64::from(max_side) + u64::from(long) / 2) / u64::from(long);
        u32::try_from(scaled.max(1)).unwrap_or(u32::MAX)
    };
    (scale(width), scale(height))
}

/// JPEG for opaque pictures, PNG when there's transparency; `None` when nothing would shrink.
pub fn plan(width: u32, height: u32, has_alpha: bool) -> Option<Plan> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let (new_width, new_height) = fit(width, height, MAX_SIDE);
    let resized = (new_width, new_height) != (width, height);
    if has_alpha && !resized {
        return None;
    }
    Some(Plan {
        width: new_width,
        height: new_height,
        format: if has_alpha { Format::Png } else { Format::Jpeg },
    })
}

/// The shrunk copy replaces the original only when it saves at least a fifth.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn worth_keeping(before: usize, after: usize) -> bool {
    after > 0 && after.saturating_mul(5) <= before.saturating_mul(4)
}

/// A lone image copy, from the helper's `image-copied <count> <width> <height> <alpha 0|1>`.
#[derive(Debug, PartialEq, Eq)]
pub struct Copied {
    pub change_count: u64,
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
}

pub fn parse_copied(text: &str) -> Option<Copied> {
    let mut parts = text.split(' ');
    let copied = Copied {
        change_count: parts.next()?.parse().ok()?,
        width: parts.next()?.parse().ok()?,
        height: parts.next()?.parse().ok()?,
        has_alpha: match parts.next()? {
            "1" => true,
            "0" => false,
            _ => return None,
        },
    };
    parts.next().is_none().then_some(copied)
}

/// `shrink-image <count> <width> <height> <jpeg|png>` for the helper.
pub fn command(change_count: u64, plan: Plan) -> String {
    format!(
        "shrink-image {change_count} {} {} {}",
        plan.width,
        plan.height,
        plan.format.id()
    )
}

/// Reads [`command`]'s arguments back (the Windows helper's side).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_command(args: &str) -> Option<(u64, Plan)> {
    let mut parts = args.split(' ');
    let count = parts.next()?.parse().ok()?;
    let width: u32 = parts.next()?.parse().ok()?;
    let height: u32 = parts.next()?.parse().ok()?;
    let format = Format::from_id(parts.next()?)?;
    if parts.next().is_some() || width == 0 || height == 0 {
        return None;
    }
    Some((
        count,
        Plan {
            width,
            height,
            format,
        },
    ))
}

/// Width, height and transparency from a PNG's header chunks (a `tRNS` chunk counts as transparency).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn png_info(png: &[u8]) -> Option<(u32, u32, bool)> {
    if png.get(..8)? != b"\x89PNG\r\n\x1a\n" || png.get(12..16)? != b"IHDR" {
        return None;
    }
    let be = |at: usize| Some(u32::from_be_bytes(png.get(at..at + 4)?.try_into().ok()?));
    let (width, height) = (be(16)?, be(20)?);
    let mut alpha = matches!(png.get(25)?, 4 | 6);
    let mut at = 8;
    while !alpha && at + 8 <= png.len() {
        let length = usize::try_from(be(at)?).ok()?;
        match png.get(at + 4..at + 8)? {
            b"tRNS" => alpha = true,
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        at = at.checked_add(12)?.checked_add(length)?;
    }
    Some((width, height, alpha))
}

/// Width and height of a packed DIB (`CF_DIB`); negative heights are top-down rows.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn dib_size(dib: &[u8]) -> Option<(u32, u32)> {
    let le = |at: usize| Some(i32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
    if le(0)? < 40 {
        return None;
    }
    let width = u32::try_from(le(4)?).ok().filter(|w| *w > 0)?;
    let height = le(8)?.unsigned_abs();
    (height > 0).then_some((width, height))
}

/// A `.bmp` file around a packed DIB, so an image decoder can read it.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn bmp_file(dib: &[u8]) -> Option<Vec<u8>> {
    dib_size(dib)?;
    let u32_at = |at: usize| Some(u32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
    let header = u32_at(0)?;
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let compression = u32_at(16)?;
    let used = u32_at(32)?;
    // BI_BITFIELDS after a plain 40-byte header carries three colour masks.
    let masks = if header == 40 && compression == 3 {
        12
    } else {
        0
    };
    let palette = if used > 0 {
        used
    } else if bits <= 8 {
        1 << bits
    } else {
        0
    };
    let offset = 14 + header + masks + palette * 4;
    let size = u32::try_from(dib.len() + 14).ok()?;
    if offset > size {
        return None;
    }
    let mut file = Vec::with_capacity(dib.len() + 14);
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&size.to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&offset.to_le_bytes());
    file.extend_from_slice(dib);
    Some(file)
}

/// Straight-alpha BGRA laid over white, for formats without transparency.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn on_white(bgra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bgra.len());
    for pixel in bgra.as_chunks::<4>().0 {
        let alpha = u16::from(pixel[3]);
        let blend = |channel: u8| {
            let mixed = (u16::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255;
            u8::try_from(mixed).unwrap_or(u8::MAX)
        };
        out.extend_from_slice(&[blend(pixel[0]), blend(pixel[1]), blend(pixel[2]), 255]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_the_long_side_and_keeps_the_shape() {
        assert_eq!(fit(3840, 2160, MAX_SIDE), (1920, 1080));
        assert_eq!(fit(2160, 3840, MAX_SIDE), (1080, 1920));
        assert_eq!(fit(1920, 1200, MAX_SIDE), (1920, 1200));
        assert_eq!(fit(800, 600, MAX_SIDE), (800, 600), "never upscales");
        assert_eq!(fit(10_000, 3, MAX_SIDE), (1920, 1), "never zero");
        assert_eq!(fit(0, 0, MAX_SIDE), (0, 0));
    }

    #[test]
    fn opaque_goes_jpeg_and_transparent_stays_png() {
        assert_eq!(
            plan(3024, 1964, false),
            Some(Plan {
                width: 1920,
                height: 1247,
                format: Format::Jpeg
            })
        );
        assert_eq!(
            plan(800, 600, false),
            Some(Plan {
                width: 800,
                height: 600,
                format: Format::Jpeg
            }),
            "small opaque images may still shrink as JPEG"
        );
        assert_eq!(
            plan(4000, 1000, true),
            Some(Plan {
                width: 1920,
                height: 480,
                format: Format::Png
            })
        );
        assert_eq!(plan(800, 600, true), None, "nothing to gain");
        assert_eq!(plan(0, 600, false), None);
        assert_eq!(plan(20_000, 20_000, false), None, "too big to decode");
    }

    #[test]
    fn only_a_fifth_smaller_is_kept() {
        assert!(worth_keeping(1000, 800));
        assert!(!worth_keeping(1000, 801));
        assert!(!worth_keeping(1000, 0));
        assert!(!worth_keeping(0, 0));
    }

    #[test]
    fn reads_the_helpers_image_message() {
        assert_eq!(
            parse_copied("42 3024 1964 0"),
            Some(Copied {
                change_count: 42,
                width: 3024,
                height: 1964,
                has_alpha: false
            })
        );
        assert_eq!(parse_copied("42 10 10 1").map(|c| c.has_alpha), Some(true));
        assert_eq!(parse_copied("42 10 10 yes"), None);
        assert_eq!(parse_copied("42 10 10"), None);
        assert_eq!(parse_copied("42 10 10 1 extra"), None);
        assert_eq!(parse_copied("x 10 10 1"), None);
    }

    #[test]
    fn commands_round_trip() {
        let plan = Plan {
            width: 1920,
            height: 1080,
            format: Format::Jpeg,
        };
        let line = command(7, plan);
        assert_eq!(line, "shrink-image 7 1920 1080 jpeg");
        assert_eq!(
            parse_command(line.strip_prefix("shrink-image ").unwrap()),
            Some((7, plan))
        );
        assert_eq!(parse_command("7 0 1080 jpeg"), None);
        assert_eq!(parse_command("7 10 10 webp"), None);
        assert_eq!(parse_command("7 10 10 png x"), None);
    }

    fn png_header(colour: u8, extra: &[u8]) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&3024u32.to_be_bytes());
        png.extend_from_slice(&1964u32.to_be_bytes());
        png.extend_from_slice(&[8, colour, 0, 0, 0, 0, 0, 0, 0]);
        png.extend_from_slice(extra);
        png
    }

    #[test]
    fn reads_png_size_and_transparency() {
        assert_eq!(png_info(&png_header(2, b"")), Some((3024, 1964, false)));
        assert_eq!(png_info(&png_header(6, b"")), Some((3024, 1964, true)));
        let trns = b"\0\0\0\x01tRNS\0\0\0\0\0";
        assert_eq!(png_info(&png_header(3, trns)), Some((3024, 1964, true)));
        let idat_first = b"\0\0\0\0IDAT\0\0\0\0\0\0\0\x01tRNS\0\0\0\0\0";
        assert_eq!(
            png_info(&png_header(2, idat_first)),
            Some((3024, 1964, false))
        );
        assert_eq!(png_info(b"GIF89a"), None);
        assert_eq!(png_info(&png_header(2, b"")[..20]), None);
    }

    fn dib_header(width: i32, height: i32, bits: u16, compression: u32) -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&width.to_le_bytes());
        dib.extend_from_slice(&height.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&bits.to_le_bytes());
        dib.extend_from_slice(&compression.to_le_bytes());
        dib.extend_from_slice(&[0; 20]);
        dib
    }

    #[test]
    fn reads_dib_size_and_wraps_it_as_a_bmp() {
        let mut dib = dib_header(2, -1, 32, 0);
        dib.extend_from_slice(&[0; 8]);
        assert_eq!(dib_size(&dib), Some((2, 1)), "top-down rows");
        let bmp = bmp_file(&dib).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 62);
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);
        let mut fields = dib_header(1, 1, 32, 3);
        fields.extend_from_slice(&[0; 16]);
        assert_eq!(
            u32::from_le_bytes(bmp_file(&fields).unwrap()[10..14].try_into().unwrap()),
            66,
            "colour masks come before the pixels"
        );
        assert_eq!(dib_size(&dib_header(0, 5, 32, 0)), None);
        assert_eq!(dib_size(&[1, 2, 3]), None);
        assert_eq!(bmp_file(&dib_header(4, 4, 8, 0)), None, "palette missing");
    }

    #[test]
    fn transparency_turns_white() {
        assert_eq!(
            on_white(&[10, 20, 30, 255, 10, 20, 30, 0, 0, 0, 0, 128]),
            [10, 20, 30, 255, 255, 255, 255, 255, 127, 127, 127, 255]
        );
    }
}
