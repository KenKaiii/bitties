// The hand-drawn picker every capture tool shares: drag an area with the pencil, or click a window with the camera.
import AppKit

final class Picker {
    enum Mode { case area, window }

    enum Picked {
        // Global AppKit coordinates, and the screen the area was dragged on.
        case area(NSRect, NSScreen)
        case window(CGWindowID, NSRect)
    }

    struct Window {
        let id: CGWindowID
        let frame: NSRect
    }

    // The open picker, so Esc and Space from the shortcut tap reach it.
    private(set) static var current: Picker?

    private(set) var mode: Mode
    private(set) var hovered: Window?
    private(set) var hoverSeed: UInt32 = 1
    // Space doesn't switch mid-drag.
    var dragging = false
    private let switches: Bool
    private let hints: [Mode: String]
    private let onDone: (Picked?) -> Void
    private var panels: [NSPanel] = []
    private var windows: [Window] = []

    private init(mode: Mode, switches: Bool, hints: [Mode: String], onDone: @escaping (Picked?) -> Void) {
        self.mode = mode
        self.switches = switches
        self.hints = hints
        self.onDone = onDone
    }

    var cursor: NSCursor { mode == .area ? Pencil.cursor : Camera.cursor }
    var hint: String { hints[mode] ?? "" }

    // Replaces any picker already open, which counts as cancelled.
    static func show(mode: Mode, switches: Bool, hints: [Mode: String], onDone: @escaping (Picked?) -> Void) {
        _ = cancelCurrent()
        let picker = Picker(mode: mode, switches: switches, hints: hints, onDone: onDone)
        current = picker
        picker.present()
    }

    static func cancelCurrent() -> Bool {
        guard let current else { return false }
        current.finish(nil)
        return true
    }

    // Space switches between area and window; true while a picker is open, so the app in front never sees it.
    static func switchCurrent(isRepeat: Bool) -> Bool {
        guard let current else { return false }
        if !isRepeat { current.switchMode() }
        return true
    }

    // `pick <area|window|text|agent>` from Rust for a screenshot. Answers `picked` with `area x y w h` (global
    // top-left points) or `window <id>`, `pick-cancelled`, or `pick-unavailable` without Screen Recording,
    // where Rust falls back to macOS's own picker.
    static func pickForShot(_ kind: String) {
        guard CGPreflightScreenCaptureAccess() else {
            emit("pick-unavailable")
            return
        }
        let area: String
        switch kind {
        case "text": area = "Drag over the text  ·  Space for a window  ·  Esc to cancel"
        case "agent": area = "Drag an area for your agent  ·  Space for a window  ·  Esc to cancel"
        default: area = "Drag an area  ·  Space for a window  ·  Esc to cancel"
        }
        let hints: [Mode: String] = [.area: area, .window: "Click a window  ·  Space to drag an area  ·  Esc to cancel"]
        show(mode: kind == "window" ? .window : .area, switches: true, hints: hints) { picked in
            // Gives the dim panels time to leave the screen, so the shot doesn't catch them.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) {
                switch picked {
                case let .area(rect, _):
                    let top = (NSScreen.screens.first?.frame.maxY ?? 0) - rect.maxY
                    let numbers = [rect.minX, top, rect.width, rect.height].map { String(Int($0.rounded())) }
                    emit("picked", ["text": "area " + numbers.joined(separator: " ")])
                case let .window(id, _):
                    emit("picked", ["text": "window \(id)"])
                case nil:
                    emit("pick-cancelled")
                }
            }
        }
    }

    private func present() {
        let mouse = NSEvent.mouseLocation
        if mode == .window {
            loadWindows()
            hover(at: mouse)
        }
        panels = NSScreen.screens.map { screen in
            let panel = NSPanel(contentRect: screen.frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
            panel.isOpaque = false
            panel.backgroundColor = .clear
            panel.level = .screenSaver
            panel.hasShadow = false
            panel.hidesOnDeactivate = false
            // Set outright, so clicks on the clear, undimmed window still land here rather than pass through.
            panel.ignoresMouseEvents = false
            panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
            panel.setFrame(screen.frame, display: false)
            let view = SelectionView(frame: NSRect(origin: .zero, size: screen.frame.size), picker: self, screen: screen)
            view.showsHint = NSMouseInRect(mouse, screen.frame, false)
            panel.contentView = view
            panel.orderFrontRegardless()
            return panel
        }
        _ = Self.allowBackgroundCursor
        cursor.push()
        cursor.set()
    }

    // macOS ignores cursor changes from an app that isn't in front. This window-server switch (private,
    // as screenshot tools use) shows the drawn cursors without taking focus; if it's ever gone, the arrow stays.
    static let allowBackgroundCursor: Void = {
        typealias Connection = @convention(c) () -> Int32
        typealias SetProperty = @convention(c) (Int32, Int32, CFString, CFTypeRef) -> Int32
        let handle = dlopen(nil, RTLD_NOW)
        guard let connection = dlsym(handle, "_CGSDefaultConnection"),
              let setProperty = dlsym(handle, "CGSSetConnectionProperty") else { return }
        let id = unsafeBitCast(connection, to: Connection.self)()
        _ = unsafeBitCast(setProperty, to: SetProperty.self)(id, id, "SetsCursorInBackground" as CFString, kCFBooleanTrue)
    }()

    func finish(_ picked: Picked?) {
        guard Self.current === self else { return }
        Self.current = nil
        NSCursor.pop()
        for panel in panels {
            (panel.contentView as? SelectionView)?.stopShimmer()
            panel.orderOut(nil)
        }
        panels = []
        onDone(picked)
    }

    func pickHovered() {
        guard let hovered else { return }
        finish(.window(hovered.id, hovered.frame))
    }

    private func switchMode() {
        guard switches, !dragging else { return }
        mode = mode == .area ? .window : .area
        hovered = nil
        if mode == .window {
            loadWindows()
            hover(at: NSEvent.mouseLocation)
        }
        for panel in panels {
            guard let view = panel.contentView else { continue }
            panel.invalidateCursorRects(for: view)
            view.needsDisplay = true
        }
        cursor.set()
    }

    // Ordinary app windows on screen, front to back, in AppKit coordinates; Bitties' own are left out.
    private func loadWindows() {
        let own = ProcessInfo.processInfo.processIdentifier
        let top = NSScreen.screens.first?.frame.maxY ?? 0
        let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
        let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] ?? []
        windows = list.compactMap { info in
            guard (info[kCGWindowLayer as String] as? Int) == 0,
                  (info[kCGWindowOwnerPID as String] as? Int32) != own,
                  (info[kCGWindowAlpha as String] as? Double ?? 1) > 0,
                  let id = info[kCGWindowNumber as String] as? CGWindowID,
                  let dict = info[kCGWindowBounds as String] as? NSDictionary,
                  let bounds = CGRect(dictionaryRepresentation: dict as CFDictionary),
                  bounds.width >= 40, bounds.height >= 40 else { return nil }
            return Window(id: id, frame: NSRect(x: bounds.minX, y: top - bounds.maxY, width: bounds.width, height: bounds.height))
        }
    }

    func hover(at point: NSPoint) {
        guard mode == .window else { return }
        let found = windows.first { $0.frame.contains(point) }
        guard found?.id != hovered?.id else { return }
        hovered = found
        hoverSeed &+= 1
        for panel in panels { panel.contentView?.needsDisplay = true }
    }
}

// Full-screen, see-through panel content: drag to draw an area, or point at a window; pen-sketched in ink and tomato.
final class SelectionView: NSView {
    // Only the screen under the mouse says what to do, so the hint isn't repeated on every display.
    var showsHint = false
    private static let hintFont = NSFont.systemFont(ofSize: 14, weight: .semibold)
    private static let sizeFont = NSFont.monospacedDigitSystemFont(ofSize: 13, weight: .semibold)
    // Warm ink rather than black, dark enough to read as "Bitties is waiting" over a dark desktop.
    private static let dim = Pill.ink.withAlphaComponent(0.36)
    private weak var picker: Picker?
    private let screen: NSScreen
    private var start: NSPoint?
    private var current: NSPoint?
    private var seed: UInt32 = 1
    private var shimmer: Timer?

    init(frame: NSRect, picker: Picker, screen: NSScreen) {
        self.picker = picker
        self.screen = screen
        super.init(frame: frame)
    }

    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: picker?.cursor ?? Pencil.cursor)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: self))
    }

    // The app in front still resets the cursor as the mouse moves over it; take it back each time.
    override func mouseMoved(with event: NSEvent) {
        picker?.cursor.set()
        picker?.hover(at: NSEvent.mouseLocation)
    }

    private var selection: NSRect? {
        guard let start, let current else { return nil }
        return NSRect(x: min(start.x, current.x), y: min(start.y, current.y), width: abs(current.x - start.x), height: abs(current.y - start.y))
    }

    private func point(_ event: NSEvent) -> NSPoint {
        let point = convert(event.locationInWindow, from: nil)
        return NSPoint(x: min(max(point.x, bounds.minX), bounds.maxX), y: min(max(point.y, bounds.minY), bounds.maxY))
    }

    override func mouseDown(with event: NSEvent) {
        guard let picker else { return }
        guard picker.mode == .area else {
            picker.hover(at: NSEvent.mouseLocation)
            return
        }
        start = point(event)
        current = start
        picker.dragging = true
        startShimmer()
        needsDisplay = true
    }

    override func mouseDragged(with event: NSEvent) {
        guard start != nil else { return }
        current = point(event)
        needsDisplay = true
    }

    override func mouseUp(with event: NSEvent) {
        guard let picker else { return }
        guard start != nil else {
            if picker.mode == .window { picker.pickHovered() }
            return
        }
        stopShimmer()
        picker.dragging = false
        current = point(event)
        let rect = selection
        start = nil
        current = nil
        guard let rect, rect.width >= 8, rect.height >= 8, let window else {
            picker.finish(nil)
            return
        }
        picker.finish(.area(rect.offsetBy(dx: window.frame.minX, dy: window.frame.minY), screen))
    }

    override func rightMouseDown(with event: NSEvent) {
        picker?.finish(nil)
    }

    // Redraws the pen lines a few times a second while dragging, like a hand-drawn cartoon line.
    private func startShimmer() {
        guard shimmer == nil, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else { return }
        let timer = Timer(timeInterval: 0.14, repeats: true) { [weak self] _ in
            guard let self, self.start != nil, self.window?.isVisible == true else {
                self?.stopShimmer()
                return
            }
            self.seed &+= 1
            self.needsDisplay = true
        }
        RunLoop.main.add(timer, forMode: .common)
        shimmer = timer
    }

    func stopShimmer() {
        shimmer?.invalidate()
        shimmer = nil
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let picker else { return }
        Self.dim.setFill()
        bounds.fill()
        if picker.mode == .window {
            drawWindow(picker)
            return
        }
        guard let rect = selection, let current else {
            if showsHint { drawHint(picker.hint, low: false) }
            return
        }
        NSColor.clear.setFill()
        rect.fill(using: .copy)
        Sketch.edge(rect, seed: seed &* 31)
        drawSize(of: rect, near: current)
    }

    // The window under the pointer comes through undimmed, with a pen outline just outside it.
    private func drawWindow(_ picker: Picker) {
        if let hovered = picker.hovered, let window {
            let local = hovered.frame.offsetBy(dx: -window.frame.minX, dy: -window.frame.minY)
            if local.intersects(bounds) {
                NSColor.clear.setFill()
                local.intersection(bounds).fill(using: .copy)
                Sketch.windowEdge(local, seed: picker.hoverSeed &* 31)
            }
        }
        if showsHint { drawHint(picker.hint, low: true) }
    }

    // The size on a paper tag beside the pointer, flipped to stay on screen near the edges.
    private func drawSize(of rect: NSRect, near point: NSPoint) {
        let text = "\(Int(rect.width.rounded())) × \(Int(rect.height.rounded()))" as NSString
        let size = Sketch.tagSize(text, font: Self.sizeFont, padding: NSSize(width: 12, height: 6))
        let gap: CGFloat = 16
        var origin = NSPoint(x: point.x + gap, y: point.y - gap - size.height)
        if origin.x + size.width > bounds.maxX - 6 { origin.x = point.x - gap - size.width }
        if origin.y < bounds.minY + 6 { origin.y = point.y + gap }
        Sketch.tag(text, font: Self.sizeFont, in: NSRect(origin: origin, size: size), seed: seed &+ UInt32(text.length) &* 97)
    }

    // A paper tag: mid-screen until a drag starts, or low down while pointing at windows, clear of them.
    private func drawHint(_ hint: String, low: Bool) {
        guard !hint.isEmpty else { return }
        let text = hint as NSString
        let size = Sketch.tagSize(text, font: Self.hintFont, padding: NSSize(width: 18, height: 9))
        let y = low ? 72 : ((bounds.height - size.height) / 2).rounded()
        let rect = NSRect(x: ((bounds.width - size.width) / 2).rounded(), y: y, width: size.width, height: size.height)
        Sketch.tag(text, font: Self.hintFont, in: rect, seed: low ? 17 : 13)
    }
}
