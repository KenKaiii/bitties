// ⌥⇧⌘C: Bitties' own drawn loupe over a frozen copy of each screen; clicking copies the pixel as #RRGGBB.
import AppKit
@preconcurrency import ScreenCaptureKit

// Only touched on the main queue.
final class Loupe: @unchecked Sendable {
    // Pixels across the lens, and how big each one is drawn.
    static let pixels = 15
    static let cell: CGFloat = 8

    private static var current: Loupe?
    private var panels: [NSPanel] = []
    private var views: [FrozenView] = []

    // Without Screen Recording the screens can't be frozen, so macOS's own magnifier picks instead.
    static func pick() {
        guard current == nil else { return }
        guard CGPreflightScreenCaptureAccess() else {
            Capture.sample()
            return
        }
        let loupe = Loupe()
        current = loupe
        let displays = NSScreen.screens.compactMap { screen in
            (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID).map { ($0, screen.backingScaleFactor) }
        }
        Task {
            let images = await Self.freeze(displays)
            DispatchQueue.main.async {
                guard current === loupe else { return }
                let shots = NSScreen.screens.compactMap { screen -> (NSScreen, CGImage)? in
                    let id = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID
                    return images.first { $0.0 == id }.map { (screen, $0.1) }
                }
                guard !shots.isEmpty else {
                    current = nil
                    Capture.sample()
                    return
                }
                loupe.present(shots)
            }
        }
    }

    static func cancelCurrent() -> Bool {
        guard let current else { return false }
        current.finish(nil)
        return true
    }

    // One still image per display, Bitties' own windows left out, at the display's full pixel size.
    private static func freeze(_ displays: [(CGDirectDisplayID, CGFloat)]) async -> [(CGDirectDisplayID, CGImage)] {
        guard let content = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true) else { return [] }
        let own = content.applications.filter { $0.processID == ProcessInfo.processInfo.processIdentifier }
        var images: [(CGDirectDisplayID, CGImage)] = []
        for (id, scale) in displays {
            guard let display = content.displays.first(where: { $0.displayID == id }) else { continue }
            let config = SCStreamConfiguration()
            config.width = Int(CGFloat(display.width) * scale)
            config.height = Int(CGFloat(display.height) * scale)
            config.showsCursor = false
            let filter = SCContentFilter(display: display, excludingApplications: own, exceptingWindows: [])
            guard let image = try? await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config) else { continue }
            images.append((id, image))
        }
        return images
    }

    private func present(_ shots: [(NSScreen, CGImage)]) {
        for (screen, image) in shots {
            let panel = NSPanel(contentRect: screen.frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
            panel.isOpaque = true
            panel.level = .screenSaver
            panel.hasShadow = false
            panel.hidesOnDeactivate = false
            panel.ignoresMouseEvents = false
            panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
            panel.setFrame(screen.frame, display: false)
            let view = FrozenView(frame: NSRect(origin: .zero, size: screen.frame.size), image: image, loupe: self)
            panel.contentView = view
            panel.orderFrontRegardless()
            panels.append(panel)
            views.append(view)
        }
        _ = Picker.allowBackgroundCursor
        Eyedropper.cursor.push()
        Eyedropper.cursor.set()
        moved(to: NSEvent.mouseLocation)
    }

    func moved(to point: NSPoint) {
        for view in views { view.show(at: point) }
    }

    func pick(at point: NSPoint) {
        finish(views.lazy.compactMap { $0.hex(at: point) }.first)
    }

    func finish(_ hex: String?) {
        guard Self.current === self else { return }
        Self.current = nil
        if !panels.isEmpty { NSCursor.pop() }
        for panel in panels { panel.orderOut(nil) }
        panels = []
        views = []
        Capture.copyColour(hex)
    }
}

// A frozen screen with the lens beside the eyedropper while the pointer is over it.
final class FrozenView: NSView {
    private let image: CGImage
    private weak var loupe: Loupe?
    private let lens = LensView(frame: .zero)

    init(frame: NSRect, image: CGImage, loupe: Loupe) {
        self.image = image
        self.loupe = loupe
        super.init(frame: frame)
        wantsLayer = true
        layer?.contents = image
        layer?.contentsGravity = .resize
        lens.isHidden = true
        addSubview(lens)
    }

    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: Eyedropper.cursor)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: self))
    }

    override func mouseMoved(with event: NSEvent) {
        Eyedropper.cursor.set()
        loupe?.moved(to: NSEvent.mouseLocation)
    }

    override func mouseDown(with event: NSEvent) {
        loupe?.pick(at: NSEvent.mouseLocation)
    }

    override func rightMouseDown(with event: NSEvent) {
        loupe?.finish(nil)
    }

    // The image pixel under a global point, counted from the image's top-left; nil off this screen.
    private func pixel(at point: NSPoint) -> (x: Int, y: Int)? {
        guard let window, window.frame.contains(point) else { return nil }
        let scaleX = CGFloat(image.width) / bounds.width
        let scaleY = CGFloat(image.height) / bounds.height
        let x = Int(((point.x - window.frame.minX) * scaleX).rounded(.down))
        let y = Int(((window.frame.maxY - point.y) * scaleY).rounded(.down))
        return (min(max(x, 0), image.width - 1), min(max(y, 0), image.height - 1))
    }

    func show(at point: NSPoint) {
        guard let window, let pixel = pixel(at: point) else {
            lens.isHidden = true
            return
        }
        let half = Loupe.pixels / 2
        let crop = CGRect(x: pixel.x - half, y: pixel.y - half, width: Loupe.pixels, height: Loupe.pixels)
        lens.update(patch: Self.patch(of: image, crop), hex: Self.hex(of: image, x: pixel.x, y: pixel.y))
        // Up and right of the pointer, clear of the eyedropper, flipped to stay on screen.
        let local = NSPoint(x: point.x - window.frame.minX, y: point.y - window.frame.minY)
        let size = lens.frame.size
        var origin = NSPoint(x: local.x + 26, y: local.y + 22)
        if origin.x + size.width > bounds.maxX - 6 { origin.x = local.x - 26 - size.width }
        if origin.y + size.height > bounds.maxY - 6 { origin.y = local.y - 30 - size.height }
        lens.setFrameOrigin(NSPoint(x: origin.x.rounded(), y: origin.y.rounded()))
        lens.isHidden = false
    }

    func hex(at point: NSPoint) -> String? {
        guard let pixel = pixel(at: point) else { return nil }
        return Self.hex(of: image, x: pixel.x, y: pixel.y)
    }

    // The pixels round the pointer; past a screen edge they show as paper.
    private static func patch(of image: CGImage, _ rect: CGRect) -> CGImage? {
        let size = Loupe.pixels
        guard let context = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0,
                                      space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
        context.setFillColor(Pill.paper.cgColor)
        context.fill(CGRect(x: 0, y: 0, width: size, height: size))
        let visible = rect.intersection(CGRect(x: 0, y: 0, width: image.width, height: image.height))
        if !visible.isNull, let part = image.cropping(to: visible) {
            // Image rows count from the top; the context's from the bottom.
            let x = visible.minX - rect.minX
            let y = rect.maxY - visible.maxY
            context.draw(part, in: CGRect(x: x, y: y, width: visible.width, height: visible.height))
        }
        return context.makeImage()
    }

    private static func hex(of image: CGImage, x: Int, y: Int) -> String? {
        guard let one = image.cropping(to: CGRect(x: x, y: y, width: 1, height: 1)) else { return nil }
        var bytes = [UInt8](repeating: 0, count: 4)
        let drawn = bytes.withUnsafeMutableBytes { buffer -> Bool in
            guard let context = CGContext(data: buffer.baseAddress, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                                          space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                          bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return false }
            context.draw(one, in: CGRect(x: 0, y: 0, width: 1, height: 1))
            return true
        }
        return drawn ? String(format: "#%02X%02X%02X", bytes[0], bytes[1], bytes[2]) : nil
    }
}

// The lens: magnified pixels in a pen-sketched frame, the centre pixel marked in tomato, the hex on a tag below.
final class LensView: NSView {
    private static let font = NSFont.monospacedSystemFont(ofSize: 13, weight: .semibold)
    private static let margin: CGFloat = 6
    private static let tagGap: CGFloat = 8
    private var patch: CGImage?
    private var hex = ""

    private static var glass: CGFloat { CGFloat(Loupe.pixels) * Loupe.cell }
    private static var tagSize: NSSize { Sketch.tagSize("#000000", font: font, padding: NSSize(width: 12, height: 5)) }

    override init(frame: NSRect) {
        let size = NSSize(width: Self.glass + Self.margin * 2, height: Self.glass + Self.margin * 2 + Self.tagGap + Self.tagSize.height)
        super.init(frame: NSRect(origin: frame.origin, size: size))
    }

    required init?(coder: NSCoder) { nil }

    func update(patch: CGImage?, hex: String?) {
        self.patch = patch
        self.hex = hex ?? ""
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        let glass = NSRect(x: Self.margin, y: Self.margin + Self.tagSize.height + Self.tagGap, width: Self.glass, height: Self.glass)
        if let patch, let context = NSGraphicsContext.current?.cgContext {
            context.saveGState()
            context.interpolationQuality = .none
            context.draw(patch, in: glass)
            context.restoreGState()
        }
        // The seed is fixed, so the frame stays still while the pixels change under it.
        var sketch = Sketch(seed: 23)
        let frame = sketch.box(glass, wobble: 0.8, over: 3)
        Sketch.stroke(frame, Pill.paper, width: 4.5)
        Sketch.stroke(frame, Pill.ink, width: 1.8)

        let middle = CGFloat(Loupe.pixels / 2) * Loupe.cell
        let mark = NSRect(x: glass.minX + middle, y: glass.minY + middle, width: Loupe.cell, height: Loupe.cell).insetBy(dx: -1, dy: -1)
        let ring = NSBezierPath(rect: mark)
        Sketch.stroke(ring, Pill.paper, width: 3.4)
        Sketch.stroke(ring, Pill.accent, width: 1.6)

        guard !hex.isEmpty else { return }
        let size = Self.tagSize
        let tag = NSRect(x: (bounds.width - size.width) / 2, y: Self.margin - 2, width: size.width, height: size.height)
        Sketch.tag(hex as NSString, font: Self.font, in: tag, seed: 29)
    }
}
