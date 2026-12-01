// The hand-drawn look for the pickers: drawn cursors, pen-sketched lines and paper tags.
import AppKit

// Seeded, so a line only changes when the shimmer frame does, not on every mouse move.
struct Sketch {
    private var state: UInt32

    init(seed: UInt32) {
        state = seed == 0 ? 1 : seed
    }

    private mutating func next() -> CGFloat {
        state = state &* 1_664_525 &+ 1_013_904_223
        return CGFloat(state) / 4_294_967_296 - 0.5
    }

    // One pen stroke from a to b: a slight bow, a little waver, and a small overshoot at each end.
    mutating func line(from a: NSPoint, to b: NSPoint, wobble: CGFloat, over: CGFloat, into path: NSBezierPath) {
        let length = max(hypot(b.x - a.x, b.y - a.y), 1)
        let ux = (b.x - a.x) / length, uy = (b.y - a.y) / length
        let nx = -uy, ny = ux
        let o1 = over * (0.6 + next()), o2 = over * (0.6 + next())
        let from = NSPoint(x: a.x - ux * o1 + nx * next() * wobble, y: a.y - uy * o1 + ny * next() * wobble)
        let to = NSPoint(x: b.x + ux * o2 + nx * next() * wobble, y: b.y + uy * o2 + ny * next() * wobble)
        let steps = max(1, Int((length / 60).rounded()))
        let bow = next() * wobble * 2
        path.move(to: from)
        for step in 1...steps {
            let t0 = (CGFloat(step) - 0.5) / CGFloat(steps)
            let t1 = CGFloat(step) / CGFloat(steps)
            let control = NSPoint(
                x: from.x + (to.x - from.x) * t0 + nx * (bow + next() * wobble),
                y: from.y + (to.y - from.y) * t0 + ny * (bow + next() * wobble)
            )
            path.curve(to: NSPoint(x: from.x + (to.x - from.x) * t1, y: from.y + (to.y - from.y) * t1), controlPoint: control)
        }
    }

    // Four strokes round `rect`, crossing at the corners like a quick pen sketch.
    mutating func box(_ rect: NSRect, wobble: CGFloat, over: CGFloat) -> NSBezierPath {
        let path = NSBezierPath()
        let corners = [
            NSPoint(x: rect.minX, y: rect.maxY), NSPoint(x: rect.maxX, y: rect.maxY),
            NSPoint(x: rect.maxX, y: rect.minY), NSPoint(x: rect.minX, y: rect.minY),
        ]
        for index in corners.indices {
            line(from: corners[index], to: corners[(index + 1) % 4], wobble: wobble, over: over, into: path)
        }
        path.lineCapStyle = .round
        path.lineJoinStyle = .round
        return path
    }

    static func stroke(_ path: NSBezierPath, _ colour: NSColor, width: CGFloat) {
        colour.setStroke()
        path.lineWidth = width
        path.stroke()
    }

    // Paper inside a pen outline, with `text` centred.
    static func tag(_ text: NSString, font: NSFont, in rect: NSRect, seed: UInt32) {
        let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: Pill.ink]
        Pill.paper.setFill()
        NSBezierPath(roundedRect: rect.insetBy(dx: 1, dy: 1), xRadius: 3, yRadius: 3).fill()
        var sketch = Sketch(seed: seed)
        let outline = sketch.box(rect.insetBy(dx: 2.5, dy: 2.5), wobble: 0.7, over: 2.2)
        stroke(outline, Pill.paper, width: 4.6)
        stroke(outline, Pill.ink, width: 1.6)
        let size = text.size(withAttributes: attributes)
        text.draw(at: NSPoint(x: rect.midX - size.width / 2, y: rect.midY - size.height / 2), withAttributes: attributes)
    }

    static func tagSize(_ text: NSString, font: NSFont, padding: NSSize) -> NSSize {
        let size = text.size(withAttributes: [.font: font])
        return NSSize(width: ceil(size.width) + padding.width * 2, height: ceil(size.height) + padding.height * 2)
    }

    // A dragged area's edge, drawn twice: ink on an oat line, then a looser tomato pass. Inside stays exactly `rect`.
    static func edge(_ rect: NSRect, seed: UInt32) {
        var sketch = Sketch(seed: seed)
        let ink = sketch.box(rect, wobble: 0.9, over: 5)
        let tomato = sketch.box(rect, wobble: 1.1, over: 3.5)
        stroke(ink, Pill.paper, width: 4.5)
        stroke(ink, Pill.ink, width: 1.8)
        stroke(tomato, Pill.accent, width: 1.4)
    }

    // Just outside a window, so the pen never hides the window's own edge.
    static func windowEdge(_ rect: NSRect, seed: UInt32) {
        edge(rect.insetBy(dx: -4, dy: -4), seed: seed)
    }

    static func polygon(_ points: [NSPoint]) -> NSBezierPath {
        let path = NSBezierPath()
        path.move(to: points[0])
        for point in points.dropFirst() { path.line(to: point) }
        path.close()
        path.lineJoinStyle = .round
        return path
    }

    // Two pen ticks above and left of an exact point, to line it up by.
    static func ticks(at point: NSPoint) {
        let ticks = NSBezierPath()
        ticks.move(to: NSPoint(x: point.x, y: point.y - 8.9))
        ticks.curve(to: NSPoint(x: point.x, y: point.y - 4.3), controlPoint1: NSPoint(x: point.x - 0.1, y: point.y - 7.3), controlPoint2: NSPoint(x: point.x + 0.1, y: point.y - 5.9))
        ticks.move(to: NSPoint(x: point.x - 8.9, y: point.y + 0.1))
        ticks.curve(to: NSPoint(x: point.x - 4.3, y: point.y), controlPoint1: NSPoint(x: point.x - 7.3, y: point.y - 0.1), controlPoint2: NSPoint(x: point.x - 5.8, y: point.y + 0.1))
        ticks.lineCapStyle = .round
        stroke(ticks, Pill.paper, width: 4.75)
        stroke(ticks, Pill.ink, width: 1.75)
    }

    // A cursor drawn at any backing scale, in a flipped square of `size` points.
    static func cursor(size: CGFloat, hotSpot: NSPoint, draw: @escaping () -> Void) -> NSCursor {
        let image = NSImage(size: NSSize(width: size, height: size), flipped: true) { _ in
            draw()
            return true
        }
        return NSCursor(image: image, hotSpot: hotSpot)
    }
}

// A little tomato pencil whose tip is the exact point, with two pen ticks to line it up by.
// Every ink line sits on a wider oat one, so it reads over light, dark and busy screens.
enum Pencil {
    // The tip is drawn on the centre of pixel (20, 20); the hot spot is that pixel's corner.
    static let cursor = Sketch.cursor(size: 44, hotSpot: NSPoint(x: 20, y: 20), draw: draw)

    private static func draw() {
        let tip = NSPoint(x: 20.5, y: 20.5)
        Sketch.ticks(at: tip)
        let outline = Sketch.polygon([tip, NSPoint(x: 23.6, y: 30.4), NSPoint(x: 33.7, y: 40.5), NSPoint(x: 40.5, y: 33.7), NSPoint(x: 30.4, y: 23.6)])
        Pill.paper.setFill()
        outline.fill()
        Sketch.stroke(outline, Pill.paper, width: 4)

        let body = Sketch.polygon([NSPoint(x: 23.6, y: 30.4), NSPoint(x: 33.7, y: 40.5), NSPoint(x: 40.5, y: 33.7), NSPoint(x: 30.4, y: 23.6)])
        Pill.accent.setFill()
        body.fill()
        Sketch.stroke(body, Pill.ink, width: 1.5)

        let wood = NSBezierPath()
        wood.move(to: tip)
        wood.line(to: NSPoint(x: 23.6, y: 30.4))
        wood.curve(to: NSPoint(x: 30.4, y: 23.6), controlPoint1: NSPoint(x: 25.5, y: 29.6), controlPoint2: NSPoint(x: 28.9, y: 27))
        wood.close()
        wood.lineJoinStyle = .round
        Pill.paper.setFill()
        wood.fill()
        Sketch.stroke(wood, Pill.ink, width: 1.5)

        Pill.ink.setFill()
        Sketch.polygon([tip, NSPoint(x: 21.6, y: 24), NSPoint(x: 24, y: 21.6)]).fill()

        let shine = NSBezierPath()
        shine.move(to: NSPoint(x: 27, y: 33.5))
        shine.line(to: NSPoint(x: 33.4, y: 27))
        shine.lineCapStyle = .round
        Sketch.stroke(shine, Pill.ink.withAlphaComponent(0.5), width: 1.2)
    }
}

// A doodled tomato camera for picking a window; the hot spot is the middle of its lens.
enum Camera {
    static let cursor = Sketch.cursor(size: 44, hotSpot: NSPoint(x: 22, y: 22), draw: draw)

    private static func draw() {
        let body = NSRect(x: 9, y: 13, width: 27, height: 19)
        let rounded = NSBezierPath(roundedRect: body, xRadius: 3.5, yRadius: 3.5)
        let bump = Sketch.polygon([NSPoint(x: 15.5, y: 13.5), NSPoint(x: 17.6, y: 9.6), NSPoint(x: 26, y: 9.6), NSPoint(x: 28, y: 13.5)])
        Sketch.stroke(rounded, Pill.paper, width: 5)
        Sketch.stroke(bump, Pill.paper, width: 5)
        Pill.accent.setFill()
        bump.fill()
        rounded.fill()
        Sketch.stroke(bump, Pill.ink, width: 1.5)
        var sketch = Sketch(seed: 7)
        Sketch.stroke(sketch.box(body, wobble: 0.45, over: 0.8), Pill.ink, width: 1.5)

        let flash = NSBezierPath(roundedRect: NSRect(x: 12, y: 16, width: 4.2, height: 2.8), xRadius: 0.8, yRadius: 0.8)
        Pill.paper.setFill()
        flash.fill()
        Sketch.stroke(flash, Pill.ink, width: 1.1)

        let lens = NSBezierPath(ovalIn: NSRect(x: 22.5 - 6.6, y: 22.5 - 6.6, width: 13.2, height: 13.2))
        Pill.paper.setFill()
        lens.fill()
        Sketch.stroke(lens, Pill.ink, width: 1.6)
        let ring = NSBezierPath(ovalIn: NSRect(x: 22.5 - 3.4, y: 22.5 - 3.4, width: 6.8, height: 6.8))
        Sketch.stroke(ring, Pill.ink.withAlphaComponent(0.55), width: 1.1)
        Pill.ink.setFill()
        NSBezierPath(ovalIn: NSRect(x: 21.5, y: 21.5, width: 2, height: 2)).fill()

        let shine = NSBezierPath()
        shine.move(to: NSPoint(x: 31.5, y: 17))
        shine.line(to: NSPoint(x: 31.5, y: 27.5))
        shine.lineCapStyle = .round
        Sketch.stroke(shine, Pill.ink.withAlphaComponent(0.45), width: 1.2)
    }
}

// A glass eyedropper with a tomato bulb, pointing up-left like the pencil; the tip is the pixel picked.
enum Eyedropper {
    static let cursor = Sketch.cursor(size: 44, hotSpot: NSPoint(x: 20, y: 20), draw: draw)

    // `along` the dropper from its tip and `across` it.
    private static func point(_ along: CGFloat, _ across: CGFloat) -> NSPoint {
        let unit = sqrt(0.5)
        return NSPoint(x: 20.5 + (along - across) * unit, y: 20.5 + (along + across) * unit)
    }

    private static func draw() {
        Sketch.ticks(at: point(0, 0))
        let glass = Sketch.polygon([point(0, 0), point(5, -2.4), point(15, -2.4), point(15, 2.4), point(5, 2.4)])
        let collar = Sketch.polygon([point(14.5, -3.9), point(17.6, -3.9), point(17.6, 3.9), point(14.5, 3.9)])
        let bulb = NSBezierPath()
        bulb.move(to: point(17.6, -3.1))
        bulb.line(to: point(22, -3.7))
        bulb.curve(to: point(22, 3.7), controlPoint1: point(27.6, -4.1), controlPoint2: point(27.6, 4.1))
        bulb.line(to: point(17.6, 3.1))
        bulb.close()
        bulb.lineJoinStyle = .round
        for shape in [glass, collar, bulb] { Sketch.stroke(shape, Pill.paper, width: 4.5) }

        Pill.paper.setFill()
        glass.fill()
        Sketch.stroke(glass, Pill.ink, width: 1.5)
        Pill.ink.setFill()
        Sketch.polygon([point(0, 0), point(3.6, -1.7), point(3.6, 1.7)]).fill()
        Pill.accent.setFill()
        bulb.fill()
        Sketch.stroke(bulb, Pill.ink, width: 1.5)
        Pill.ink.setFill()
        collar.fill()
        Sketch.stroke(collar, Pill.ink, width: 1.2)

        let shine = NSBezierPath()
        shine.move(to: point(19.6, -1.5))
        shine.line(to: point(23.4, -1.7))
        shine.lineCapStyle = .round
        Sketch.stroke(shine, Pill.paper.withAlphaComponent(0.8), width: 1.1)
    }
}

// Drawn open and closed hands for things you can drag or click; the hot spot is the palm.
enum Hand {
    static let open = Sketch.cursor(size: 32, hotSpot: NSPoint(x: 16, y: 16), draw: drawOpen)
    static let closed = Sketch.cursor(size: 32, hotSpot: NSPoint(x: 16, y: 16), draw: drawClosed)

    private static func capsule(_ from: NSPoint, _ to: NSPoint, width: CGFloat) -> (NSBezierPath, CGFloat) {
        let path = NSBezierPath()
        path.move(to: from)
        path.line(to: to)
        path.lineCapStyle = .round
        return (path, width)
    }

    // One silhouette: an oat halo, an ink outline, then paper; width 0 means a filled shape.
    private static func silhouette(_ parts: [(NSBezierPath, CGFloat)]) {
        for (colour, extra) in [(Pill.paper, 6.0), (Pill.ink, 2.8)] {
            for (path, width) in parts {
                Sketch.stroke(path, colour, width: width + extra)
                if width == 0 {
                    colour.setFill()
                    path.fill()
                }
            }
        }
        for (path, width) in parts {
            if width == 0 {
                Pill.paper.setFill()
                path.fill()
            } else {
                Sketch.stroke(path, Pill.paper, width: width)
            }
        }
    }

    private static func gaps(_ lines: [(NSPoint, NSPoint)]) {
        let path = NSBezierPath()
        for (from, to) in lines {
            path.move(to: from)
            path.line(to: to)
        }
        path.lineCapStyle = .round
        Sketch.stroke(path, Pill.ink, width: 1.2)
    }

    private static func drawOpen() {
        silhouette([
            capsule(NSPoint(x: 11.2, y: 21.5), NSPoint(x: 6.8, y: 16.4), width: 3.8),
            capsule(NSPoint(x: 23.2, y: 16), NSPoint(x: 24.2, y: 10.6), width: 3.6),
            capsule(NSPoint(x: 19.8, y: 14.5), NSPoint(x: 20.2, y: 6.6), width: 3.6),
            capsule(NSPoint(x: 16.2, y: 14), NSPoint(x: 16.2, y: 5.2), width: 3.6),
            capsule(NSPoint(x: 12.6, y: 14.5), NSPoint(x: 12.2, y: 6.8), width: 3.6),
            (NSBezierPath(roundedRect: NSRect(x: 10.6, y: 12.5, width: 14.8, height: 15), xRadius: 5.5, yRadius: 5.5), 0),
        ])
        gaps([
            (NSPoint(x: 14.4, y: 14), NSPoint(x: 14.3, y: 8.6)),
            (NSPoint(x: 18, y: 14), NSPoint(x: 18.1, y: 8.4)),
            (NSPoint(x: 21.6, y: 15), NSPoint(x: 21.9, y: 12)),
        ])
    }

    private static func drawClosed() {
        silhouette([
            (NSBezierPath(ovalIn: NSRect(x: 9.8, y: 9, width: 5, height: 5)), 0),
            (NSBezierPath(ovalIn: NSRect(x: 13.5, y: 8.3, width: 5, height: 5)), 0),
            (NSBezierPath(ovalIn: NSRect(x: 17.2, y: 8.5, width: 5, height: 5)), 0),
            (NSBezierPath(ovalIn: NSRect(x: 20.5, y: 10, width: 4.6, height: 4.6)), 0),
            (NSBezierPath(roundedRect: NSRect(x: 9.6, y: 11.5, width: 15.2, height: 14), xRadius: 5, yRadius: 5), 0),
        ])
        gaps([
            (NSPoint(x: 14.2, y: 11.2), NSPoint(x: 14.2, y: 14.2)),
            (NSPoint(x: 17.9, y: 10.8), NSPoint(x: 17.9, y: 13.8)),
            (NSPoint(x: 21.3, y: 11.6), NSPoint(x: 21.3, y: 14.4)),
        ])
        let thumb = capsule(NSPoint(x: 9.6, y: 19.4), NSPoint(x: 15.8, y: 17), width: 3.4)
        Sketch.stroke(thumb.0, Pill.ink, width: thumb.1 + 2.8)
        Sketch.stroke(thumb.0, Pill.paper, width: thumb.1)
    }
}
