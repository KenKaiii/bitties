//! The colour picker: a loupe over a frozen screen; clicking copies the pixel as #RRGGBB.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::HDC;

use super::audio::{self, Sound};
use super::overlay;
use super::select::{self, Frozen, Mouse, Reply, Tool, edge_pad, inflate, tag_margin};
use super::sketch::{self, Cursor};
use super::{clipboard, emit_text, on_helper};

// Odd, so one pixel sits in the middle.
const CELLS: i32 = 15;
static PICKING: AtomicBool = AtomicBool::new(false);

pub fn hex([b, g, r, _]: [u8; 4]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

struct Loupe {
    screen: RECT,
    at: POINT,
    picked: bool,
    zoom: i32,
    scale: f32,
}

impl Loupe {
    fn font(&self) -> i32 {
        (13.0 * self.scale).round() as i32
    }

    // The magnified square and the hex tag under it, up and right of the pointer so the
    // eyedropper never covers them, flipped to stay on screen.
    fn frame(&self) -> (RECT, RECT) {
        let size = CELLS * self.zoom;
        let (text_width, text_height) = overlay::measure("#000000", self.font());
        let tag_width = text_width + (24.0 * self.scale) as i32;
        let tag_height = text_height + (10.0 * self.scale) as i32;
        let gap = (8.0 * self.scale) as i32;
        let total = size + gap + tag_height;
        let mut left = self.at.x + (26.0 * self.scale) as i32;
        let mut top = self.at.y - (22.0 * self.scale) as i32 - total;
        if left + size > self.screen.right {
            left = self.at.x - (26.0 * self.scale) as i32 - size;
        }
        if top < self.screen.top {
            top = self.at.y + (30.0 * self.scale) as i32;
        }
        let lens = RECT {
            left,
            top,
            right: left + size,
            bottom: top + size,
        };
        let tag_left = left + (size - tag_width) / 2;
        let tag = RECT {
            left: tag_left,
            top: lens.bottom + gap,
            right: tag_left + tag_width,
            bottom: lens.bottom + gap + tag_height,
        };
        (lens, tag)
    }

    fn area(&self) -> RECT {
        let (lens, tag) = self.frame();
        let pad = edge_pad(self.scale).max(tag_margin(self.scale));
        inflate(
            RECT {
                left: lens.left.min(tag.left),
                right: lens.right.max(tag.right),
                bottom: tag.bottom,
                ..lens
            },
            pad,
        )
    }
}

fn floats(rect: RECT) -> (f32, f32, f32, f32) {
    (
        rect.left as f32,
        rect.top as f32,
        (rect.right - rect.left) as f32,
        (rect.bottom - rect.top) as f32,
    )
}

impl Tool for Loupe {
    fn paint(&mut self, frozen: &Frozen, dc: HDC, clip: RECT) {
        frozen.paint_screen(dc, clip, false);
        let (lens, tag) = self.frame();
        let half = CELLS / 2;
        let source = RECT {
            left: self.at.x - half,
            top: self.at.y - half,
            right: self.at.x + half + 1,
            bottom: self.at.y + half + 1,
        };
        frozen.paint_zoomed(dc, source, lens);
        let centre = RECT {
            left: lens.left + half * self.zoom,
            top: lens.top + half * self.zoom,
            right: lens.left + (half + 1) * self.zoom,
            bottom: lens.top + (half + 1) * self.zoom,
        };
        let mut strokes = sketch::frame(floats(lens), self.scale);
        strokes.extend(sketch::mark(floats(inflate(centre, 1)), self.scale));
        select::paint_strokes(frozen, dc, &strokes, inflate(lens, edge_pad(self.scale)));
        if let Some(pixel) = frozen.pixel(self.at.x, self.at.y) {
            select::paint_tag(frozen, dc, tag, &hex(pixel), self.font(), 29, self.scale);
        }
    }

    fn mouse(&mut self, event: Mouse, at: POINT) -> Reply {
        let before = self.area();
        self.at = at;
        match event {
            Mouse::Up => {
                self.picked = true;
                Reply::done()
            }
            Mouse::Down | Mouse::Move => Reply::redraw(vec![before, self.area()]),
        }
    }

    fn cancel(&mut self) -> Reply {
        self.picked = false;
        Reply::done()
    }

    fn cursor(&self) -> Cursor {
        Cursor::Eyedropper
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

/// Opens the loupe; Esc or a right click gives up.
pub fn pick() {
    if PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let at = overlay::cursor();
    let scale = overlay::scale_at(at);
    let loupe = Loupe {
        screen: select::virtual_screen(),
        at,
        picked: false,
        zoom: (8.0 * scale).round() as i32,
        scale,
    };
    thread::spawn(move || {
        let hex = select::run(loupe, false, || {})
            .ok()
            .and_then(|(loupe, frozen)| {
                loupe
                    .picked
                    .then(|| frozen.pixel(loupe.at.x, loupe.at.y))
                    .flatten()
                    .map(hex)
            });
        on_helper(move || {
            PICKING.store(false, Ordering::Release);
            let Some(hex) = hex else {
                audio::play(Sound::Soft);
                return;
            };
            match clipboard::set_text(&hex) {
                Ok(()) => {
                    overlay::show_copied_pill();
                    emit_text("colour-copied", &hex);
                }
                Err(err) => emit_text("capture-error", &err),
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::hex;

    #[test]
    fn pixels_become_uppercase_hex() {
        assert_eq!(hex([0x10, 0x80, 0xFF, 255]), "#FF8010");
        assert_eq!(hex([0, 0, 0, 0]), "#000000");
    }
}
