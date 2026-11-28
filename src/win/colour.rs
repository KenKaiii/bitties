//! The colour picker: a loupe over a frozen screen; clicking copies the pixel as #RRGGBB.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::HDC;

use super::audio::{self, Sound};
use super::draw;
use super::overlay::{self, Text};
use super::select::{self, Frozen, Mouse, Reply, Tool, inflate, outline};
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
    label: i32,
}

impl Loupe {
    // The magnified square and the hex label under it, beside the cursor and kept on screen.
    fn frame(&self) -> (RECT, RECT) {
        let size = CELLS * self.zoom;
        let gap = self.zoom * 3;
        let total = size + self.label;
        let mut left = self.at.x + gap;
        let mut top = self.at.y + gap;
        if left + size > self.screen.right {
            left = self.at.x - gap - size;
        }
        if top + total > self.screen.bottom {
            top = self.at.y - gap - total;
        }
        let lens = RECT {
            left,
            top,
            right: left + size,
            bottom: top + size,
        };
        let label = RECT {
            left,
            top: top + size,
            right: left + size,
            bottom: top + total,
        };
        (lens, label)
    }

    fn area(&self) -> RECT {
        let (lens, label) = self.frame();
        inflate(
            RECT {
                bottom: label.bottom,
                ..lens
            },
            4,
        )
    }
}

impl Tool for Loupe {
    fn paint(&mut self, frozen: &Frozen, dc: HDC, clip: RECT) {
        frozen.paint_screen(dc, clip, false);
        let (lens, label) = self.frame();
        let half = CELLS / 2;
        let source = RECT {
            left: self.at.x - half,
            top: self.at.y - half,
            right: self.at.x + half + 1,
            bottom: self.at.y + half + 1,
        };
        frozen.paint_zoomed(dc, source, lens);
        outline(frozen, dc, lens, 2);
        let centre = RECT {
            left: lens.left + half * self.zoom,
            top: lens.top + half * self.zoom,
            right: lens.left + (half + 1) * self.zoom,
            bottom: lens.top + (half + 1) * self.zoom,
        };
        outline(frozen, dc, centre, 1);
        select::fill(frozen, dc, label, draw::TOP);
        if let Some(pixel) = frozen.pixel(self.at.x, self.at.y) {
            let text = hex(pixel);
            let size = (self.label as f32 * 0.6).round() as i32;
            let (width, height) = overlay::measure(&text, size);
            overlay::draw_text(
                dc,
                &Text {
                    content: text,
                    x: label.left + (label.right - label.left - width) / 2 - frozen.left,
                    y: label.top + (label.bottom - label.top - height) / 2 - frozen.top,
                    size,
                    colour: draw::INK,
                },
            );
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
        label: (24.0 * scale).round() as i32,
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
