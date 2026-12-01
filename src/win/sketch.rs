//! The hand-drawn look of the pickers, as on the Mac (`src/dictation/sketch.swift`): seeded pen
//! lines, the drawn cursors and paper tags, painted on a `draw::Canvas`. No Win32 here, so the
//! tests run on the Mac too.
// Geometry reads best as x, y, w, h and r.
#![allow(clippy::many_single_char_names)]

use super::draw::{ACCENT, Canvas, INK, PAPER, Rgb, circle, round_rect};

pub type Point = (f32, f32);

/// Seeded, so a line only changes when the shimmer frame does, not on every mouse move.
pub struct Sketch {
    state: u32,
}

impl Sketch {
    pub fn new(seed: u32) -> Sketch {
        Sketch {
            state: if seed == 0 { 1 } else { seed },
        }
    }

    fn next(&mut self) -> f32 {
        self.state = self
            .state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        self.state as f32 / 4_294_967_296.0 - 0.5
    }

    /// One pen stroke from `a` to `b`: a slight bow, a little waver and a small overshoot at each end.
    pub fn line(&mut self, a: Point, b: Point, wobble: f32, over: f32) -> Vec<Point> {
        let length = (b.0 - a.0).hypot(b.1 - a.1).max(1.0);
        let (ux, uy) = ((b.0 - a.0) / length, (b.1 - a.1) / length);
        let (nx, ny) = (-uy, ux);
        let o1 = over * (0.6 + self.next());
        let o2 = over * (0.6 + self.next());
        let from = (
            a.0 - ux * o1 + nx * self.next() * wobble,
            a.1 - uy * o1 + ny * self.next() * wobble,
        );
        let to = (
            b.0 + ux * o2 + nx * self.next() * wobble,
            b.1 + uy * o2 + ny * self.next() * wobble,
        );
        let steps = ((length / 60.0).round() as usize).max(1);
        let bow = self.next() * wobble * 2.0;
        let mut points = vec![from];
        let mut start = from;
        for step in 1..=steps {
            let t0 = (step as f32 - 0.5) / steps as f32;
            let t1 = step as f32 / steps as f32;
            let control = (
                from.0 + (to.0 - from.0) * t0 + nx * (bow + self.next() * wobble),
                from.1 + (to.1 - from.1) * t0 + ny * (bow + self.next() * wobble),
            );
            let end = (from.0 + (to.0 - from.0) * t1, from.1 + (to.1 - from.1) * t1);
            points.extend(quad(start, control, end, 6));
            start = end;
        }
        points
    }

    /// Four strokes round `(x, y, w, h)`, crossing at the corners like a quick pen sketch.
    pub fn boxed(
        &mut self,
        (x, y, w, h): (f32, f32, f32, f32),
        wobble: f32,
        over: f32,
    ) -> Vec<Vec<Point>> {
        let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
        (0..4)
            .map(|index| self.line(corners[index], corners[(index + 1) % 4], wobble, over))
            .collect()
    }
}

fn quad(a: Point, c: Point, b: Point, steps: usize) -> impl Iterator<Item = Point> {
    (1..=steps).map(move |step| {
        let t = step as f32 / steps as f32;
        let u = 1.0 - t;
        (
            u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
            u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
        )
    })
}

fn cubic(a: Point, c1: Point, c2: Point, b: Point, steps: usize) -> impl Iterator<Item = Point> {
    (1..=steps).map(move |step| {
        let t = step as f32 / steps as f32;
        let u = 1.0 - t;
        let (k0, k1, k2, k3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        (
            k0 * a.0 + k1 * c1.0 + k2 * c2.0 + k3 * b.0,
            k0 * a.1 + k1 * c1.1 + k2 * c2.1 + k3 * b.1,
        )
    })
}

fn segment(px: f32, py: f32, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len > 0.0 {
        (((px - a.0) * dx + (py - a.1) * dy) / len).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (px - (a.0 + dx * t)).hypot(py - (a.1 + dy * t))
}

/// Signed distance to a closed polygon: negative inside.
pub fn polygon(points: Vec<Point>) -> impl Fn(f32, f32) -> f32 {
    move |px, py| {
        let mut distance = f32::MAX;
        let mut inside = false;
        for (index, &a) in points.iter().enumerate() {
            let b = points[(index + 1) % points.len()];
            distance = distance.min(segment(px, py, a, b));
            if (a.1 > py) != (b.1 > py) && px < (b.0 - a.0) * (py - a.1) / (b.1 - a.1) + a.0 {
                inside = !inside;
            }
        }
        if inside { -distance } else { distance }
    }
}

fn blend(pixel: &mut [f32; 4], Rgb(r, g, b): Rgb, coverage: f32) {
    let keep = 1.0 - coverage;
    pixel[0] = r * coverage + pixel[0] * keep;
    pixel[1] = g * coverage + pixel[1] * keep;
    pixel[2] = b * coverage + pixel[2] * keep;
    pixel[3] = coverage + pixel[3] * keep;
}

/// One pen line: points, thickness and ink, all in pixels.
pub struct Stroke {
    pub points: Vec<Point>,
    pub width: f32,
    pub colour: Rgb,
    pub alpha: f32,
}

impl Stroke {
    pub fn new(points: Vec<Point>, width: f32, colour: Rgb) -> Stroke {
        Stroke {
            points,
            width,
            colour,
            alpha: 1.0,
        }
    }

    /// Paints the line onto `canvas`, whose top-left sits at `origin`. Only the pixels near each
    /// segment are measured, so long edges stay cheap.
    pub fn paint(&self, canvas: &mut Canvas, origin: Point) {
        let half = self.width / 2.0;
        let reach = half + 1.0;
        let points: Vec<Point> = self
            .points
            .iter()
            .map(|&(x, y)| (x - origin.0, y - origin.1))
            .collect();
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &points {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let left = ((x0 - reach).floor() as i32).max(0);
        let top = ((y0 - reach).floor() as i32).max(0);
        let right = ((x1 + reach).ceil() as i32).min(canvas.width);
        let bottom = ((y1 + reach).ceil() as i32).min(canvas.height);
        if right <= left || bottom <= top {
            return;
        }
        let span = (right - left) as usize;
        let mut nearest = vec![f32::MAX; span * (bottom - top) as usize];
        let lone = [points[0], points[0]];
        let pairs = if points.len() > 1 {
            points.windows(2)
        } else {
            lone.windows(2)
        };
        for pair in pairs {
            let (a, b) = (pair[0], pair[1]);
            let sx0 = ((a.0.min(b.0) - reach).floor() as i32).max(left);
            let sy0 = ((a.1.min(b.1) - reach).floor() as i32).max(top);
            let sx1 = ((a.0.max(b.0) + reach).ceil() as i32).min(right);
            let sy1 = ((a.1.max(b.1) + reach).ceil() as i32).min(bottom);
            for y in sy0..sy1 {
                for x in sx0..sx1 {
                    let d = segment(x as f32 + 0.5, y as f32 + 0.5, a, b);
                    let slot = &mut nearest[(y - top) as usize * span + (x - left) as usize];
                    if d < *slot {
                        *slot = d;
                    }
                }
            }
        }
        for y in top..bottom {
            for x in left..right {
                let d = nearest[(y - top) as usize * span + (x - left) as usize];
                let coverage = (half + 0.5 - d).clamp(0.0, 1.0) * self.alpha;
                if coverage > 0.0 {
                    blend(
                        &mut canvas.pixels[(y * canvas.width + x) as usize],
                        self.colour,
                        coverage,
                    );
                }
            }
        }
    }
}

/// A dragged area's edge, drawn twice: ink on an oat line, then a looser tomato pass, `scale`
/// pixels to the point. The area inside stays exactly `rect`.
pub fn edge(rect: (f32, f32, f32, f32), seed: u32, scale: f32) -> Vec<Stroke> {
    let mut sketch = Sketch::new(seed);
    let ink = sketch.boxed(rect, 0.9 * scale, 5.0 * scale);
    let tomato = sketch.boxed(rect, 1.1 * scale, 3.5 * scale);
    let mut strokes: Vec<Stroke> = ink
        .iter()
        .map(|line| Stroke::new(line.clone(), 4.5 * scale, PAPER))
        .collect();
    strokes.extend(
        ink.into_iter()
            .map(|line| Stroke::new(line, 1.8 * scale, INK)),
    );
    strokes.extend(
        tomato
            .into_iter()
            .map(|line| Stroke::new(line, 1.4 * scale, ACCENT)),
    );
    strokes
}

/// The colour lens's frame: one ink pass on an oat line, with a fixed seed so it holds still.
pub fn frame(rect: (f32, f32, f32, f32), scale: f32) -> Vec<Stroke> {
    let lines = Sketch::new(23).boxed(rect, 0.8 * scale, 3.0 * scale);
    let mut strokes: Vec<Stroke> = lines
        .iter()
        .map(|line| Stroke::new(line.clone(), 4.5 * scale, PAPER))
        .collect();
    strokes.extend(
        lines
            .into_iter()
            .map(|line| Stroke::new(line, 1.8 * scale, INK)),
    );
    strokes
}

/// A tomato square round the lens's middle pixel, on oat so it shows over any colour.
pub fn mark((x, y, w, h): (f32, f32, f32, f32), scale: f32) -> Vec<Stroke> {
    let square = vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
    vec![
        Stroke::new(square.clone(), 3.4 * scale, PAPER),
        Stroke::new(square, 1.6 * scale, ACCENT),
    ]
}

/// How far an edge's pen can reach outside its rect, in pixels.
pub fn edge_reach(scale: f32) -> f32 {
    9.0 * scale + 2.0
}

/// Bands round `(left, top, right, bottom)` that hold its edge without overlapping, so each can be
/// painted on its own small canvas: top and bottom full width, left and right between them.
pub fn strips(
    (left, top, right, bottom): (i32, i32, i32, i32),
    reach: i32,
) -> Vec<(i32, i32, i32, i32)> {
    let outer = (left - reach, top - reach, right + reach, bottom + reach);
    if bottom - top <= 2 * reach {
        return vec![outer];
    }
    let (inner_top, inner_bottom) = (top + reach, bottom - reach);
    let mut bands = vec![
        (outer.0, outer.1, outer.2, inner_top),
        (outer.0, inner_bottom, outer.2, outer.3),
    ];
    if right - left <= 2 * reach {
        bands.push((outer.0, inner_top, outer.2, inner_bottom));
    } else {
        bands.push((outer.0, inner_top, left + reach, inner_bottom));
        bands.push((right - reach, inner_top, outer.2, inner_bottom));
    }
    bands
}

/// Paper inside a pen outline, filling `canvas` less `margin` pixels all round.
pub fn tag(canvas: &mut Canvas, margin: f32, seed: u32, scale: f32) {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let body = (margin, margin, w - margin * 2.0, h - margin * 2.0);
    canvas.solid(
        (0.0, 0.0, w, h),
        PAPER,
        round_rect(
            body.0 + scale,
            body.1 + scale,
            body.2 - 2.0 * scale,
            body.3 - 2.0 * scale,
            3.0 * scale,
        ),
    );
    let inset = 2.5 * scale;
    let mut sketch = Sketch::new(seed);
    let lines = sketch.boxed(
        (
            body.0 + inset,
            body.1 + inset,
            body.2 - inset * 2.0,
            body.3 - inset * 2.0,
        ),
        0.7 * scale,
        2.2 * scale,
    );
    for line in &lines {
        Stroke::new(line.clone(), 4.6 * scale, PAPER).paint(canvas, (0.0, 0.0));
    }
    for line in lines {
        Stroke::new(line, 1.6 * scale, INK).paint(canvas, (0.0, 0.0));
    }
}

/// Unpremultiplied BGRA, as a cursor's colour bitmap wants it.
pub fn straight_bgra(canvas: &Canvas) -> Vec<u8> {
    let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut out = Vec::with_capacity(canvas.pixels.len() * 4);
    for &[r, g, b, a] in &canvas.pixels {
        if a <= 0.0 {
            out.extend([0, 0, 0, 0]);
        } else {
            out.extend([byte(b / a), byte(g / a), byte(r / a), byte(a)]);
        }
    }
    out
}

/// The drawn cursors, one per kind of pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cursor {
    Pencil,
    Camera,
    Eyedropper,
    OpenHand,
    ClosedHand,
}

impl Cursor {
    // Points across the artwork, as on the Mac.
    fn grid(self) -> f32 {
        match self {
            Cursor::Pencil | Cursor::Camera | Cursor::Eyedropper => 44.0,
            Cursor::OpenHand | Cursor::ClosedHand => 32.0,
        }
    }

    // The tip of the pencil and eyedropper, the camera's lens, or the palm; in points.
    fn hot_spot(self) -> Point {
        match self {
            Cursor::Pencil | Cursor::Eyedropper => (20.0, 20.0),
            Cursor::Camera => (22.0, 22.0),
            Cursor::OpenHand | Cursor::ClosedHand => (16.0, 16.0),
        }
    }

    /// The cursor drawn at `scale` pixels to the point, and its hot spot in pixels.
    pub fn image(self, scale: f32) -> (Canvas, (i32, i32)) {
        let size = (self.grid() * scale).round().max(1.0) as i32;
        let mut canvas = Canvas::new(size, size);
        let mut art = Art {
            canvas: &mut canvas,
            scale,
        };
        match self {
            Cursor::Pencil => art.pencil(),
            Cursor::Camera => art.camera(),
            Cursor::Eyedropper => art.eyedropper(),
            Cursor::OpenHand => art.open_hand(),
            Cursor::ClosedHand => art.closed_hand(),
        }
        let (x, y) = self.hot_spot();
        let hot = ((x * scale).floor() as i32, (y * scale).floor() as i32);
        (canvas, hot)
    }
}

/// Draws cursor artwork given in points onto a canvas `scale` pixels to the point.
struct Art<'a> {
    canvas: &'a mut Canvas,
    scale: f32,
}

impl Art<'_> {
    fn p(&self, (x, y): Point) -> Point {
        (x * self.scale, y * self.scale)
    }

    fn all(&self) -> (f32, f32, f32, f32) {
        (
            0.0,
            0.0,
            self.canvas.width as f32,
            self.canvas.height as f32,
        )
    }

    fn line(&mut self, points: &[Point], width: f32, colour: Rgb, alpha: f32) {
        let stroke = Stroke {
            points: points.iter().map(|&point| self.p(point)).collect(),
            width: width * self.scale,
            colour,
            alpha,
        };
        stroke.paint(self.canvas, (0.0, 0.0));
    }

    fn closed(&mut self, points: &[Point], width: f32, colour: Rgb) {
        let mut ring = points.to_vec();
        ring.push(points[0]);
        self.line(&ring, width, colour, 1.0);
    }

    fn fill(&mut self, points: &[Point], colour: Rgb) {
        let shape = polygon(points.iter().map(|&point| self.p(point)).collect());
        let all = self.all();
        self.canvas.solid(all, colour, shape);
    }

    // A filled shape grown by `grow` points; with `width`, only a ring of that width round its edge.
    fn shape(
        &mut self,
        distance: impl Fn(f32, f32) -> f32,
        grow: f32,
        width: Option<f32>,
        colour: Rgb,
        alpha: f32,
    ) {
        let (grow, all) = (grow * self.scale, self.all());
        match width {
            Some(width) => {
                let half = width * self.scale / 2.0;
                self.canvas.fill(
                    all,
                    |_, _| colour,
                    alpha,
                    1.0,
                    move |x, y| distance(x, y).abs() - half,
                );
            }
            None => self.canvas.fill(
                all,
                |_, _| colour,
                alpha,
                1.0,
                move |x, y| distance(x, y) - grow,
            ),
        }
    }

    fn round_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
    ) -> impl Fn(f32, f32) -> f32 + use<> {
        let s = self.scale;
        round_rect(x * s, y * s, w * s, h * s, r * s)
    }

    fn circle(&self, cx: f32, cy: f32, r: f32) -> impl Fn(f32, f32) -> f32 + use<> {
        let s = self.scale;
        circle(cx * s, cy * s, r * s)
    }

    // Two pen ticks above and left of an exact point, to line it up by.
    fn ticks(&mut self, (x, y): Point) {
        let up: Vec<Point> = std::iter::once((x, y - 8.9))
            .chain(cubic(
                (x, y - 8.9),
                (x - 0.1, y - 7.3),
                (x + 0.1, y - 5.9),
                (x, y - 4.3),
                8,
            ))
            .collect();
        let left: Vec<Point> = std::iter::once((x - 8.9, y + 0.1))
            .chain(cubic(
                (x - 8.9, y + 0.1),
                (x - 7.3, y - 0.1),
                (x - 5.8, y + 0.1),
                (x - 4.3, y),
                8,
            ))
            .collect();
        for (colour, width) in [(PAPER, 4.75), (INK, 1.75)] {
            self.line(&up, width, colour, 1.0);
            self.line(&left, width, colour, 1.0);
        }
    }

    fn pencil(&mut self) {
        let tip = (20.5, 20.5);
        self.ticks(tip);
        let body = [(23.6, 30.4), (33.7, 40.5), (40.5, 33.7), (30.4, 23.6)];
        let outline = [tip, body[0], body[1], body[2], body[3]];
        self.fill(&outline, PAPER);
        self.closed(&outline, 4.0, PAPER);
        self.fill(&body, ACCENT);
        self.closed(&body, 1.5, INK);
        let wood: Vec<Point> = [tip, (23.6, 30.4)]
            .into_iter()
            .chain(cubic(
                (23.6, 30.4),
                (25.5, 29.6),
                (28.9, 27.0),
                (30.4, 23.6),
                8,
            ))
            .collect();
        self.fill(&wood, PAPER);
        self.closed(&wood, 1.5, INK);
        self.fill(&[tip, (21.6, 24.0), (24.0, 21.6)], INK);
        self.line(&[(27.0, 33.5), (33.4, 27.0)], 1.2, INK, 0.5);
    }

    fn camera(&mut self) {
        let body = self.round_rect(9.0, 13.0, 27.0, 19.0, 3.5);
        let bump = [(15.5, 13.5), (17.6, 9.6), (26.0, 9.6), (28.0, 13.5)];
        self.shape(&body, 0.0, Some(5.0), PAPER, 1.0);
        self.closed(&bump, 5.0, PAPER);
        self.fill(&bump, ACCENT);
        self.shape(&body, 0.0, None, ACCENT, 1.0);
        self.closed(&bump, 1.5, INK);
        let mut sketch = Sketch::new(7);
        for line in sketch.boxed((9.0, 13.0, 27.0, 19.0), 0.45, 0.8) {
            self.line(&line, 1.5, INK, 1.0);
        }
        let flash = self.round_rect(12.0, 16.0, 4.2, 2.8, 0.8);
        self.shape(&flash, 0.0, None, PAPER, 1.0);
        self.shape(&flash, 0.0, Some(1.1), INK, 1.0);
        let lens = self.circle(22.5, 22.5, 6.6);
        self.shape(&lens, 0.0, None, PAPER, 1.0);
        self.shape(&lens, 0.0, Some(1.6), INK, 1.0);
        let ring = self.circle(22.5, 22.5, 3.4);
        self.shape(ring, 0.0, Some(1.1), INK, 0.55);
        let dot = self.circle(22.5, 22.5, 1.0);
        self.shape(dot, 0.0, None, INK, 1.0);
        self.line(&[(31.5, 17.0), (31.5, 27.5)], 1.2, INK, 0.45);
    }

    fn eyedropper(&mut self) {
        // `along` the dropper from its tip and `across` it, pointing up-left like the pencil.
        let at = |along: f32, across: f32| {
            let unit = std::f32::consts::FRAC_1_SQRT_2;
            (
                20.5 + (along - across) * unit,
                20.5 + (along + across) * unit,
            )
        };
        self.ticks(at(0.0, 0.0));
        let glass = [
            at(0.0, 0.0),
            at(5.0, -2.4),
            at(15.0, -2.4),
            at(15.0, 2.4),
            at(5.0, 2.4),
        ];
        let collar = [at(14.5, -3.9), at(17.6, -3.9), at(17.6, 3.9), at(14.5, 3.9)];
        let bulb: Vec<Point> = [at(17.6, -3.1), at(22.0, -3.7)]
            .into_iter()
            .chain(cubic(
                at(22.0, -3.7),
                at(27.6, -4.1),
                at(27.6, 4.1),
                at(22.0, 3.7),
                10,
            ))
            .chain([at(17.6, 3.1)])
            .collect();
        for shape in [&glass[..], &collar[..], &bulb[..]] {
            self.closed(shape, 4.5, PAPER);
        }
        self.fill(&glass, PAPER);
        self.closed(&glass, 1.5, INK);
        self.fill(&[at(0.0, 0.0), at(3.6, -1.7), at(3.6, 1.7)], INK);
        self.fill(&bulb, ACCENT);
        self.closed(&bulb, 1.5, INK);
        self.fill(&collar, INK);
        self.closed(&collar, 1.2, INK);
        self.line(&[at(19.6, -1.5), at(23.4, -1.7)], 1.1, PAPER, 0.8);
    }

    // One silhouette: an oat halo, an ink outline, then paper. Capsules are (from, to, width).
    fn silhouette(
        &mut self,
        capsules: &[(Point, Point, f32)],
        shapes: &[&dyn Fn(f32, f32) -> f32],
    ) {
        for (colour, extra) in [(PAPER, 6.0), (INK, 2.8)] {
            for &(from, to, width) in capsules {
                self.line(&[from, to], width + extra, colour, 1.0);
            }
            for shape in shapes {
                self.shape(shape, extra / 2.0, None, colour, 1.0);
            }
        }
        for &(from, to, width) in capsules {
            self.line(&[from, to], width, PAPER, 1.0);
        }
        for shape in shapes {
            self.shape(shape, 0.0, None, PAPER, 1.0);
        }
    }

    fn gaps(&mut self, lines: &[(Point, Point)]) {
        for &(from, to) in lines {
            self.line(&[from, to], 1.2, INK, 1.0);
        }
    }

    fn open_hand(&mut self) {
        let palm = self.round_rect(10.6, 12.5, 14.8, 15.0, 5.5);
        self.silhouette(
            &[
                ((11.2, 21.5), (6.8, 16.4), 3.8),
                ((23.2, 16.0), (24.2, 10.6), 3.6),
                ((19.8, 14.5), (20.2, 6.6), 3.6),
                ((16.2, 14.0), (16.2, 5.2), 3.6),
                ((12.6, 14.5), (12.2, 6.8), 3.6),
            ],
            &[&palm],
        );
        self.gaps(&[
            ((14.4, 14.0), (14.3, 8.6)),
            ((18.0, 14.0), (18.1, 8.4)),
            ((21.6, 15.0), (21.9, 12.0)),
        ]);
    }

    fn closed_hand(&mut self) {
        let knuckles = [
            self.circle(12.3, 11.5, 2.5),
            self.circle(16.0, 10.8, 2.5),
            self.circle(19.7, 11.0, 2.5),
            self.circle(22.8, 12.3, 2.3),
        ];
        let palm = self.round_rect(9.6, 11.5, 15.2, 14.0, 5.0);
        let shapes: Vec<&dyn Fn(f32, f32) -> f32> = knuckles
            .iter()
            .map(|knuckle| knuckle as &dyn Fn(f32, f32) -> f32)
            .chain([&palm as &dyn Fn(f32, f32) -> f32])
            .collect();
        self.silhouette(&[], &shapes);
        self.gaps(&[
            ((14.2, 11.2), (14.2, 14.2)),
            ((17.9, 10.8), (17.9, 13.8)),
            ((21.3, 11.6), (21.3, 14.4)),
        ]);
        self.line(&[(9.6, 19.4), (15.8, 17.0)], 3.4 + 2.8, INK, 1.0);
        self.line(&[(9.6, 19.4), (15.8, 17.0)], 3.4, PAPER, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::{Cursor, Sketch, Stroke, edge, edge_reach, polygon, straight_bgra, strips, tag};
    use crate::win::draw::{Canvas, INK};

    #[test]
    fn the_same_seed_draws_the_same_line() {
        let a = Sketch::new(42).line((0.0, 0.0), (200.0, 0.0), 1.0, 4.0);
        let b = Sketch::new(42).line((0.0, 0.0), (200.0, 0.0), 1.0, 4.0);
        let c = Sketch::new(43).line((0.0, 0.0), (200.0, 0.0), 1.0, 4.0);
        assert_eq!(a, b);
        assert_ne!(a, c, "a new shimmer frame moves the line");
        assert_eq!(
            Sketch::new(0).line((0.0, 0.0), (9.0, 9.0), 1.0, 1.0),
            Sketch::new(1).line((0.0, 0.0), (9.0, 9.0), 1.0, 1.0)
        );
    }

    #[test]
    fn a_line_overshoots_its_ends_a_little_and_stays_near_its_path() {
        for seed in 1..200 {
            let line = Sketch::new(seed).line((10.0, 50.0), (310.0, 50.0), 1.0, 5.0);
            let first = line[0];
            let last = line[line.len() - 1];
            assert!(first.0 < 10.0 && first.0 > 4.0, "{first:?}");
            assert!(last.0 > 310.0 && last.0 < 316.0, "{last:?}");
            assert!(line.iter().all(|&(_, y)| (y - 50.0).abs() < 3.0));
        }
    }

    #[test]
    fn an_edge_stays_within_its_reach() {
        for scale in [1.0, 1.5, 2.0] {
            let reach = edge_reach(scale);
            for seed in 1..100 {
                let rect = (100.0, 80.0, 240.0, 9.0);
                for stroke in edge(rect, seed, scale) {
                    let half = stroke.width / 2.0 + 1.0;
                    for &(x, y) in &stroke.points {
                        assert!(x - half >= rect.0 - reach && x + half <= rect.0 + rect.2 + reach);
                        assert!(y - half >= rect.1 - reach && y + half <= rect.1 + rect.3 + reach);
                    }
                }
            }
        }
    }

    #[test]
    fn strips_cover_the_edge_band_without_overlapping() {
        for rect in [
            (0, 0, 400, 300),
            (0, 0, 10, 300),
            (0, 0, 400, 10),
            (-50, 20, 60, 90),
        ] {
            let reach = 12;
            let bands = strips(rect, reach);
            let inside = |(l, t, r, b): (i32, i32, i32, i32), x: i32, y: i32| {
                x >= l && x < r && y >= t && y < b
            };
            for y in rect.1 - reach..rect.3 + reach {
                for x in rect.0 - reach..rect.2 + reach {
                    let near_edge = !(x >= rect.0 + reach
                        && x < rect.2 - reach
                        && y >= rect.1 + reach
                        && y < rect.3 - reach);
                    let count = bands.iter().filter(|&&band| inside(band, x, y)).count();
                    assert!(count <= 1, "{rect:?} overlaps at {x},{y}");
                    if near_edge {
                        assert_eq!(count, 1, "{rect:?} misses {x},{y}");
                    }
                }
            }
        }
    }

    #[test]
    fn strokes_and_polygons_cover_what_they_should() {
        let mut canvas = Canvas::new(20, 20);
        Stroke::new(vec![(2.0, 10.0), (18.0, 10.0)], 4.0, INK).paint(&mut canvas, (0.0, 0.0));
        let alpha = |canvas: &Canvas, x: i32, y: i32| canvas.pixels[(y * 20 + x) as usize][3];
        assert!((alpha(&canvas, 10, 10) - 1.0).abs() < 1e-6);
        assert!(alpha(&canvas, 10, 2).abs() < f32::EPSILON);
        let mut shifted = Canvas::new(20, 20);
        Stroke::new(vec![(102.0, 10.0), (118.0, 10.0)], 4.0, INK).paint(&mut shifted, (100.0, 0.0));
        assert!(
            (alpha(&shifted, 10, 10) - 1.0).abs() < 1e-6,
            "origin moves the line"
        );
        let square = polygon(vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
        assert!(square(5.0, 5.0) < 0.0);
        assert!(square(15.0, 5.0) > 0.0);
    }

    #[test]
    fn tags_are_paper_inside_and_clear_outside() {
        let mut canvas = Canvas::new(80, 30);
        tag(&mut canvas, 3.0, 13, 1.0);
        let middle = canvas.pixels[(15 * 80 + 40) as usize];
        assert!((middle[3] - 1.0).abs() < 1e-6 && middle[0] > 0.9);
        assert!(canvas.pixels[0][3] < 0.5, "the corner stays see-through");
    }

    #[test]
    fn cursors_are_sized_by_scale_and_drawn_at_their_hot_spot() {
        for (cursor, grid, hot) in [
            (Cursor::Pencil, 44, (20, 20)),
            (Cursor::Camera, 44, (22, 22)),
            (Cursor::Eyedropper, 44, (20, 20)),
            (Cursor::OpenHand, 32, (16, 16)),
            (Cursor::ClosedHand, 32, (16, 16)),
        ] {
            for scale in [1.0_f32, 1.5, 2.0] {
                let (canvas, spot) = cursor.image(scale);
                let size = (grid as f32 * scale).round() as i32;
                assert_eq!((canvas.width, canvas.height), (size, size), "{cursor:?}");
                let expected = ((hot.0 as f32 * scale) as i32, (hot.1 as f32 * scale) as i32);
                assert_eq!(spot, expected, "{cursor:?}");
                let at = canvas.pixels[(spot.1 * canvas.width + spot.0) as usize];
                assert!(
                    at[3] > 0.5,
                    "{cursor:?} at {scale}x has ink at its hot spot"
                );
            }
        }
    }

    #[test]
    fn cursor_pixels_are_unpremultiplied() {
        let mut canvas = Canvas::new(2, 1);
        canvas.pixels[0] = [0.5, 0.25, 0.0, 0.5];
        canvas.pixels[1] = [0.0, 0.0, 0.0, 0.0];
        assert_eq!(straight_bgra(&canvas), [0, 128, 255, 128, 0, 0, 0, 0]);
    }
}
