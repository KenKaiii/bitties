// ⌥⇧⌘P: floats the clipboard's image on top of everything, by the cursor.
import AppKit

// Borderless panels refuse key status by default; pins and the history panel need it for keys.
final class KeyPanel: NSPanel {
    override var canBecomeKey: Bool { true }
}

final class PinView: NSView {
    private static let minSide: CGFloat = 40
    private static let maxScale: CGFloat = 4
    private let image: NSImage
    private let data: Data
    private let type: NSPasteboard.PasteboardType
    private let natural: NSSize
    private var scale: CGFloat = 1
    var onClose: () -> Void = {}

    init(image: NSImage, data: Data, type: NSPasteboard.PasteboardType, size: NSSize) {
        self.image = image
        self.data = data
        self.type = type
        natural = image.size
        super.init(frame: NSRect(origin: .zero, size: size))
        scale = natural.width > 0 ? size.width / natural.width : 1
        wantsLayer = true
        layer?.cornerRadius = 4
        layer?.masksToBounds = true
        layer?.borderWidth = 0.5
        layer?.borderColor = Pill.border.cgColor
    }

    required init?(coder: NSCoder) { nil }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        image.draw(in: bounds, from: .zero, operation: .copy, fraction: 1)
    }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount >= 2 {
            onClose()
            return
        }
        window?.performDrag(with: event)
    }

    override func scrollWheel(with event: NSEvent) {
        let delta = event.hasPreciseScrollingDeltas ? event.scrollingDeltaY : event.scrollingDeltaY * 8
        zoom(by: 1 + delta * 0.01)
    }

    override func magnify(with event: NSEvent) {
        zoom(by: 1 + event.magnification)
    }

    override func keyDown(with event: NSEvent) {
        let modifiers = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if event.keyCode == UInt16(escapeKeyCode) {
            onClose()
        } else if modifiers == .command, event.charactersIgnoringModifiers == "c" {
            writePasteboard { $0.setData(data, forType: type) }
            copiedOverlay.show()
        } else if modifiers == .command, event.charactersIgnoringModifiers == "w" {
            onClose()
        } else {
            super.keyDown(with: event)
        }
    }

    // Grows or shrinks around the cursor, never below a thumbnail or past 4×.
    private func zoom(by factor: CGFloat) {
        guard let window, factor.isFinite, factor > 0 else { return }
        let smallest = Self.minSide / max(min(natural.width, natural.height), 1)
        let next = min(max(scale * factor, smallest), Self.maxScale)
        guard next != scale else { return }
        let frame = window.frame
        let size = NSSize(width: (natural.width * next).rounded(), height: (natural.height * next).rounded())
        let mouse = NSEvent.mouseLocation
        let anchorX = frame.width > 0 ? (mouse.x - frame.minX) / frame.width : 0.5
        let anchorY = frame.height > 0 ? (mouse.y - frame.minY) / frame.height : 0.5
        let origin = NSPoint(x: mouse.x - size.width * anchorX, y: mouse.y - size.height * anchorY)
        scale = next
        window.setFrame(NSRect(origin: origin, size: size), display: true)
    }
}

enum Pins {
    // Open pins, so they stay alive until closed.
    private static var open: [KeyPanel] = []

    static func show() {
        let pasteboard = NSPasteboard.general
        guard let (data, type) = imageData(pasteboard), let image = NSImage(data: data), image.size.width > 0 else {
            Sfx.shared.play(.soft)
            emit("pin-empty", ["message": "Copy an image first, then press ⌥⇧⌘P."])
            return
        }
        let mouse = NSEvent.mouseLocation
        let screen = NSScreen.screens.first { NSMouseInRect(mouse, $0.frame, false) } ?? NSScreen.main
        let bounds = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        // Screenshots carry their own DPI, so `size` is already in points; huge ones start at 60% of the screen.
        let fit = min(1, bounds.width * 0.6 / image.size.width, bounds.height * 0.6 / image.size.height)
        let size = NSSize(width: max(1, (image.size.width * fit).rounded()), height: max(1, (image.size.height * fit).rounded()))
        var origin = NSPoint(x: mouse.x - size.width / 2, y: mouse.y - size.height / 2)
        origin.x = min(max(origin.x, bounds.minX), bounds.maxX - size.width)
        origin.y = min(max(origin.y, bounds.minY), bounds.maxY - size.height)

        let panel = KeyPanel(
            contentRect: NSRect(origin: origin, size: size),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.level = .floating
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        let view = PinView(image: image, data: data, type: type, size: size)
        view.autoresizingMask = [.width, .height]
        view.onClose = { [weak panel] in
            guard let panel else { return }
            panel.orderOut(nil)
            open.removeAll { $0 === panel }
        }
        panel.contentView = view
        open.append(panel)
        panel.makeKeyAndOrderFront(nil)
        panel.makeFirstResponder(view)
        Sfx.shared.play(.open)
    }

    // PNG first (screenshots), then TIFF (most apps' image copies).
    private static func imageData(_ pasteboard: NSPasteboard) -> (Data, NSPasteboard.PasteboardType)? {
        for type in [NSPasteboard.PasteboardType.png, .tiff] {
            if let data = pasteboard.data(forType: type) { return (data, type) }
        }
        return nil
    }
}
