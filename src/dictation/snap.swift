// Window snapping: ⌃⌥ plus an arrow for halves, ↩ to fill the screen, C to centre, ⌫ to put it back.
// Moves the focused window through Accessibility, inside the visible part of the screen it's on.
import AppKit
import ApplicationServices

enum Snap {
    enum Action {
        case left, right, top, bottom, maximise, centre, restore
    }

    static var enabled = false
    private static let keys: [Int64: Action] = [
        123: .left, 124: .right, 126: .top, 125: .bottom, 36: .maximise, 8: .centre, 51: .restore,
    ]
    // Frames from before the first snap, per window, for ⌃⌥⌫; `applied` tells a later manual move apart.
    private static var history: [(window: AXUIElement, original: CGRect, applied: CGRect)] = []

    static func action(keyCode: Int64) -> Action? {
        keys[keyCode]
    }

    static func perform(_ action: Action) {
        guard AXIsProcessTrusted() else {
            Permissions.askOnce("accessibility")
            return
        }
        guard let window = focusedWindow(), let frame = frame(of: window),
              let primary = NSScreen.screens.first?.frame.height else {
            Sfx.shared.play(.soft)
            return
        }
        let at = history.firstIndex { CFEqual($0.window, window) }
        let target: CGRect
        if action == .restore {
            guard let at else { return }
            target = history.remove(at: at).original
        } else {
            let screen = screen(containing: frame, primaryHeight: primary)
            target = place(action, frame: frame, in: axRect(screen.visibleFrame, primaryHeight: primary))
            let original = at.flatMap { history[$0].applied == frame ? history[$0].original : nil } ?? frame
            if let at { history.remove(at: at) }
            history.append((window, original, target))
            if history.count > 32 { history.removeFirst() }
        }
        set(window, to: target)
        if let at = history.firstIndex(where: { CFEqual($0.window, window) }), let landed = self.frame(of: window) {
            history[at].applied = landed
        }
    }

    // Where a window goes, in Accessibility coordinates (top-left origin, y down).
    static func place(_ action: Action, frame: CGRect, in visible: CGRect) -> CGRect {
        let halfWidth = (visible.width / 2).rounded(.down)
        let halfHeight = (visible.height / 2).rounded(.down)
        switch action {
        case .left: return CGRect(x: visible.minX, y: visible.minY, width: halfWidth, height: visible.height)
        case .right: return CGRect(x: visible.maxX - halfWidth, y: visible.minY, width: halfWidth, height: visible.height)
        case .top: return CGRect(x: visible.minX, y: visible.minY, width: visible.width, height: halfHeight)
        case .bottom: return CGRect(x: visible.minX, y: visible.maxY - halfHeight, width: visible.width, height: halfHeight)
        case .maximise: return visible
        case .centre, .restore:
            let width = min(frame.width, visible.width)
            let height = min(frame.height, visible.height)
            return CGRect(x: (visible.midX - width / 2).rounded(), y: (visible.midY - height / 2).rounded(), width: width, height: height)
        }
    }

    // AppKit rects have their origin at the bottom left of the main display; Accessibility's at its top left.
    static func axRect(_ rect: CGRect, primaryHeight: CGFloat) -> CGRect {
        CGRect(x: rect.minX, y: primaryHeight - rect.maxY, width: rect.width, height: rect.height)
    }

    private static func screen(containing frame: CGRect, primaryHeight: CGFloat) -> NSScreen {
        let screens = NSScreen.screens
        let centre = CGPoint(x: frame.midX, y: frame.midY)
        return screens.first { axRect($0.frame, primaryHeight: primaryHeight).contains(centre) }
            ?? screens.max { overlap($0, frame, primaryHeight) < overlap($1, frame, primaryHeight) }
            ?? NSScreen.main ?? screens[0]
    }

    private static func overlap(_ screen: NSScreen, _ frame: CGRect, _ primaryHeight: CGFloat) -> CGFloat {
        let shared = axRect(screen.frame, primaryHeight: primaryHeight).intersection(frame)
        return shared.isNull ? 0 : shared.width * shared.height
    }

    private static func focusedWindow() -> AXUIElement? {
        guard let app = NSWorkspace.shared.frontmostApplication else { return nil }
        let element = AXUIElementCreateApplication(app.processIdentifier)
        // A hung app mustn't freeze the helper's main thread for AX's default six seconds.
        AXUIElementSetMessagingTimeout(element, 0.5)
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, kAXFocusedWindowAttribute as CFString, &value) == .success,
              let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        let window = value as! AXUIElement
        AXUIElementSetMessagingTimeout(window, 0.5)
        return window
    }

    private static func frame(of window: AXUIElement) -> CGRect? {
        var position = CGPoint.zero
        var size = CGSize.zero
        guard let positionValue = attribute(window, kAXPositionAttribute), AXValueGetValue(positionValue, .cgPoint, &position),
              let sizeValue = attribute(window, kAXSizeAttribute), AXValueGetValue(sizeValue, .cgSize, &size) else { return nil }
        return CGRect(origin: position, size: size)
    }

    private static func attribute(_ window: AXUIElement, _ name: String) -> AXValue? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(window, name as CFString, &value) == .success,
              let value, CFGetTypeID(value) == AXValueGetTypeID() else { return nil }
        return (value as! AXValue)
    }

    // Size, then position, then size again: a window moving to a smaller screen may refuse the size at first.
    private static func set(_ window: AXUIElement, to frame: CGRect) {
        var origin = frame.origin
        var size = frame.size
        guard let position = AXValueCreate(.cgPoint, &origin), let extent = AXValueCreate(.cgSize, &size) else { return }
        AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, extent)
        AXUIElementSetAttributeValue(window, kAXPositionAttribute as CFString, position)
        AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, extent)
    }
}
