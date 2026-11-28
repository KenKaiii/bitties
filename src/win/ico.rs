//! Wraps one PNG in an ICO file, which Windows (Vista and later) loads as an icon.

pub fn from_png(png: &[u8], size: u8) -> Vec<u8> {
    const HEADER_LEN: u32 = 6 + 16;
    let mut ico = Vec::with_capacity(HEADER_LEN as usize + png.len());
    // ICONDIR: reserved, type 1 (icon), one image.
    ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    // ICONDIRENTRY: width, height, no palette, reserved, 1 plane, 32 bpp, data size and offset.
    ico.extend_from_slice(&[size, size, 0, 0, 1, 0, 32, 0]);
    ico.extend_from_slice(&u32::try_from(png.len()).unwrap_or(u32::MAX).to_le_bytes());
    ico.extend_from_slice(&HEADER_LEN.to_le_bytes());
    ico.extend_from_slice(png);
    ico
}

#[cfg(test)]
mod tests {
    use super::from_png;

    #[test]
    fn wraps_the_png_after_a_single_entry_header() {
        let png = b"\x89PNG fake";
        let ico = from_png(png, 32);
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(&ico[6..14], &[32, 32, 0, 0, 1, 0, 32, 0]);
        assert_eq!(u32::from_le_bytes(ico[14..18].try_into().unwrap()), 9);
        assert_eq!(u32::from_le_bytes(ico[18..22].try_into().unwrap()), 22);
        assert_eq!(&ico[22..], png);
    }
}
