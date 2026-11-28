//! A tiny anti-aliased painter for the pills by the cursor: shapes are signed distance
//! functions, so edges blend smoothly without a graphics library.
// Geometry reads best as x, y, w, h and r.
#![allow(clippy::many_single_char_names)]

#[derive(Clone, Copy)]
pub struct Rgb(pub f32, pub f32, pub f32);

// The Sleepy dock palette, as on the Mac.
pub const TOP: Rgb = Rgb(1.0, 0.985, 0.958);
pub const BOTTOM: Rgb = Rgb(0.938, 0.904, 0.859);
pub const BORDER: Rgb = Rgb(0.778, 0.736, 0.691);
pub const INK: Rgb = Rgb(0.166, 0.108, 0.068);
pub const ACCENT: Rgb = Rgb(0.74, 0.238, 0.108);
pub const PAPER: Rgb = Rgb(0.968, 0.945, 0.908);
pub const RED: Rgb = Rgb(1.0, 0.231, 0.188);

/// Premultiplied RGBA, row by row from the top.
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Canvas {
        let width = width.max(1);
        let height = height.max(1);
        Canvas {
            width,
            height,
            pixels: vec![[0.0; 4]; (width * height) as usize],
        }
    }

    /// Paints `colour` where `distance(x, y)` is negative, `softness` pixels of blur at the edge.
    pub fn fill(
        &mut self,
        bounds: (f32, f32, f32, f32),
        colour: impl Fn(f32, f32) -> Rgb,
        alpha: f32,
        softness: f32,
        distance: impl Fn(f32, f32) -> f32,
    ) {
        let pad = softness + 1.0;
        let x0 = ((bounds.0 - pad).floor() as i32).max(0);
        let y0 = ((bounds.1 - pad).floor() as i32).max(0);
        let x1 = ((bounds.2 + pad).ceil() as i32).min(self.width);
        let y1 = ((bounds.3 + pad).ceil() as i32).min(self.height);
        let soft = softness.max(1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let coverage = (0.5 - distance(px, py) / soft).clamp(0.0, 1.0) * alpha;
                if coverage <= 0.0 {
                    continue;
                }
                let Rgb(r, g, b) = colour(px, py);
                let pixel = &mut self.pixels[(y * self.width + x) as usize];
                let keep = 1.0 - coverage;
                pixel[0] = r * coverage + pixel[0] * keep;
                pixel[1] = g * coverage + pixel[1] * keep;
                pixel[2] = b * coverage + pixel[2] * keep;
                pixel[3] = coverage + pixel[3] * keep;
            }
        }
    }

    pub fn solid(
        &mut self,
        bounds: (f32, f32, f32, f32),
        colour: Rgb,
        distance: impl Fn(f32, f32) -> f32,
    ) {
        self.fill(bounds, |_, _| colour, 1.0, 1.0, distance);
    }

    /// Premultiplied BGRA bytes, as `UpdateLayeredWindow` wants them.
    pub fn bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for [r, g, b, a] in &self.pixels {
            out.extend([*b, *g, *r, *a].map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8));
        }
        out
    }
}

pub fn round_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |px, py| {
        let r = r.min(w / 2.0).min(h / 2.0);
        let qx = (px - (x + w / 2.0)).abs() - (w / 2.0 - r);
        let qy = (py - (y + h / 2.0)).abs() - (h / 2.0 - r);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    }
}

pub fn circle(cx: f32, cy: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |px, py| (px - cx).hypot(py - cy) - r
}

pub fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> impl Fn(f32, f32) -> f32 {
    move |px, py| {
        let rx = rx.max(0.01);
        let ry = ry.max(0.01);
        ((px - cx) / rx)
            .hypot((py - cy) / ry)
            .mul_add(rx.min(ry), -rx.min(ry))
    }
}

fn segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len > 0.0 {
        (((px - a.0) * dx + (py - a.1) * dy) / len).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (px - (a.0 + dx * t)).hypot(py - (a.1 + dy * t))
}

/// A round-capped line through `points`, `width` thick.
pub fn stroke(points: Vec<(f32, f32)>, width: f32) -> impl Fn(f32, f32) -> f32 {
    move |px, py| {
        points
            .windows(2)
            .map(|pair| segment(px, py, pair[0], pair[1]))
            .fold(f32::MAX, f32::min)
            - width / 2.0
    }
}

/// Points along a circular arc, angles in radians with y pointing down.
pub fn arc(cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Vec<(f32, f32)> {
    (0..=24)
        .map(|step| {
            let angle = from + (to - from) * step as f32 / 24.0;
            (cx + r * angle.cos(), cy + r * angle.sin())
        })
        .collect()
}

/// Maps the 40-unit artwork of the dock bitties onto a box at (x, y), `size` pixels wide.
pub struct Art {
    pub x: f32,
    pub y: f32,
    pub size: f32,
}

impl Art {
    fn p(&self, x: f32, y: f32) -> (f32, f32) {
        (self.x + x * self.size / 40.0, self.y + y * self.size / 40.0)
    }

    fn s(&self, v: f32) -> f32 {
        v * self.size / 40.0
    }

    fn bounds(&self) -> (f32, f32, f32, f32) {
        (self.x, self.y, self.x + self.size, self.y + self.size)
    }

    fn rect(&self, canvas: &mut Canvas, colour: Rgb, (x, y, w, h, r): (f32, f32, f32, f32, f32)) {
        let (px, py) = self.p(x, y);
        canvas.solid(
            self.bounds(),
            colour,
            round_rect(px, py, self.s(w), self.s(h), self.s(r)),
        );
    }

    fn dot(&self, canvas: &mut Canvas, colour: Rgb, x: f32, y: f32, r: f32) {
        let (cx, cy) = self.p(x, y);
        canvas.solid(self.bounds(), colour, circle(cx, cy, self.s(r)));
    }

    fn line(&self, canvas: &mut Canvas, colour: Rgb, points: &[(f32, f32)], width: f32) {
        let points = points.iter().map(|&(x, y)| self.p(x, y)).collect();
        canvas.solid(self.bounds(), colour, stroke(points, self.s(width)));
    }

    /// Snap, the camera; at pill size the viewfinder marks drown out the face, so it's just eyes.
    pub fn snap(&self, canvas: &mut Canvas, winking: bool) {
        self.rect(canvas, ACCENT, (15.0, 5.0, 10.0, 7.0, 2.0));
        self.rect(canvas, ACCENT, (6.0, 10.0, 28.0, 24.0, 7.0));
        self.dot(canvas, PAPER, 15.0, 22.0, 3.2);
        if winking {
            // A happy closed eye: a little downward curve.
            self.line(
                canvas,
                PAPER,
                &arc(25.0, 19.0, 3.6, 0.35, std::f32::consts::PI - 0.35),
                2.6,
            );
        } else {
            self.dot(canvas, PAPER, 25.0, 22.0, 3.2);
        }
    }

    /// Hum, the microphone; `mouth` 0...1 opens with the voice, `thinking` looks up.
    pub fn hum(&self, canvas: &mut Canvas, mouth: f32, thinking: bool) {
        self.line(
            canvas,
            ACCENT,
            &arc(20.0, 19.0, 12.0, 0.0, std::f32::consts::PI),
            3.0,
        );
        self.line(canvas, ACCENT, &[(20.0, 31.0), (20.0, 35.0)], 3.0);
        self.line(canvas, ACCENT, &[(14.0, 36.5), (26.0, 36.5)], 3.0);
        self.rect(canvas, ACCENT, (12.0, 3.0, 16.0, 25.0, 8.0));
        let look = if thinking { -2.0 } else { 0.0 };
        self.dot(canvas, PAPER, 16.5, 13.5 + look, 2.0);
        self.dot(canvas, PAPER, 23.5, 13.5 + look, 2.0);
        let open = if thinking { 0.0 } else { mouth.min(1.0) };
        if open > 0.05 {
            let (cx, cy) = self.p(20.0, 21.0);
            canvas.solid(
                self.bounds(),
                PAPER,
                ellipse(cx, cy, self.s(3.0), self.s(2.6 * open)),
            );
        }
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    Rgb(
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}

/// Oat body with a gloss over the top half, a warm hairline and a soft shadow underneath.
pub fn pill_body(canvas: &mut Canvas, x: f32, y: f32, w: f32, h: f32, scale: f32) {
    let r = h / 2.0;
    let shadow = 6.0 * scale;
    canvas.fill(
        (x, y, x + w, y + h + 2.0 * scale),
        |_, _| INK,
        0.22,
        shadow,
        round_rect(x, y + 2.0 * scale, w, h, r),
    );
    canvas.fill(
        (x, y, x + w, y + h),
        |_, py| {
            let t = ((py - y) / h).clamp(0.0, 1.0);
            let base = mix(TOP, BOTTOM, t);
            // The gloss fades in towards the top edge.
            let gloss = if t < 0.5 { (0.5 - t) * 1.4 } else { 0.0 };
            mix(base, Rgb(1.0, 1.0, 1.0), gloss)
        },
        1.0,
        1.0,
        round_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r - 0.5),
    );
    let ring = round_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r - 0.5);
    canvas.solid((x, y, x + w, y + h), BORDER, move |px, py| {
        ring(px, py).abs() - 0.5 * scale.max(1.0)
    });
}

#[cfg(test)]
mod tests {
    use super::{Canvas, INK, circle, round_rect};

    #[test]
    fn shapes_cover_their_inside_and_blend_at_the_edge() {
        let mut canvas = Canvas::new(20, 20);
        canvas.solid((0.0, 0.0, 20.0, 20.0), INK, circle(10.0, 10.0, 5.0));
        let alpha = |x: i32, y: i32| canvas.pixels[(y * 20 + x) as usize][3];
        assert!((alpha(10, 10) - 1.0).abs() < 1e-6);
        assert!(alpha(0, 0).abs() < f32::EPSILON);
        let edge = alpha(14, 10);
        assert!(edge > 0.0 && edge <= 1.0);
        assert!(round_rect(0.0, 0.0, 10.0, 10.0, 2.0)(5.0, 5.0) < 0.0);
        assert!(
            round_rect(0.0, 0.0, 10.0, 10.0, 2.0)(0.2, 0.2) > 0.0,
            "corners are rounded"
        );
        assert_eq!(canvas.bgra().len(), 20 * 20 * 4);
    }
}
