// First-run setup: permission status and prompts, the drag-me-in panel under System Settings,
// and one-click fixes for the macOS shortcuts that clash with Bitties'.
import AVFoundation
import AppKit
import ApplicationServices

// Apple's speech model, as `prepare()` last saw it: checking, preparing, ready or failed.
var speechModel = "checking"

enum Permissions {
    // Screen Recording granted after launch only works once Bitties is reopened.
    private static let screenAtLaunch = CGPreflightScreenCaptureAccess()
    private static var screenWorks = false
    private static var screenChecking = false
    private static var screenCheckedAt = Date.distantPast
    private static var asked = Set<String>()

    static func micState() -> String {
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: return "allowed"
        case .notDetermined: return "ask"
        default: return "denied"
        }
    }

    // allowed, checking, relaunch (switched on, not working yet) or off.
    static func screenState() -> String {
        guard CGPreflightScreenCaptureAccess() else { return "off" }
        guard screenAtLaunch else { return "relaunch" }
        if screenWorks { return "allowed" }
        let checkedOnce = screenCheckedAt != Date.distantPast
        checkScreen()
        return checkedOnce ? "relaunch" : "checking"
    }

    // Preflight can say yes before a relaunch, so one real throwaway screenshot decides.
    private static func checkScreen() {
        guard !screenChecking, Date().timeIntervalSince(screenCheckedAt) > 4 else { return }
        screenChecking = true
        DispatchQueue.global(qos: .utility).async {
            let file = NSTemporaryDirectory() + "bitties-screencheck-\(getpid()).jpg"
            let task = Process()
            task.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            task.arguments = ["-x", "-t", "jpg", file]
            var ok = false
            if (try? task.run()) != nil {
                task.waitUntilExit()
                let size = ((try? FileManager.default.attributesOfItem(atPath: file))?[.size] as? Int) ?? 0
                ok = task.terminationStatus == 0 && size > 0
            }
            try? FileManager.default.removeItem(atPath: file)
            DispatchQueue.main.async {
                screenChecking = false
                screenCheckedAt = Date()
                if ok {
                    screenWorks = true
                    report()
                }
            }
        }
    }

    // One `perms` event with every row's state, as a JSON object in `text`.
    static func report() {
        let state: [String: Any] = [
            "mic": micState(),
            "accessibility": AXIsProcessTrusted(),
            "input": CGPreflightListenEventAccess(),
            "screen": screenState(),
            "screenshots": Shortcuts.screenshotsClash() ? "clash" : "free",
            "globe": Shortcuts.globeClash() ? "clash" : "free",
            "speech": speechModel,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: state, options: [.sortedKeys]),
              let text = String(data: data, encoding: .utf8) else { return }
        emit("perms", ["text": text])
    }

    // Shows macOS's own prompt; Settings-only permissions get registered in their list.
    static func request(_ kind: String) {
        switch kind {
        case "mic":
            AVCaptureDevice.requestAccess(for: .audio) { _ in
                DispatchQueue.main.async { report() }
            }
            return
        case "accessibility":
            _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
        case "input":
            _ = CGRequestListenEventAccess()
        case "screen":
            _ = CGRequestScreenCaptureAccess()
        default:
            return
        }
        report()
    }

    // For tools that fail without access: asks once per run, so a user who skipped setup still gets the prompt.
    static func askOnce(_ kind: String) {
        guard !asked.contains(kind) else { return }
        asked.insert(kind)
        request(kind)
    }

    static func granted(_ kind: String) -> Bool {
        switch kind {
        case "accessibility": return AXIsProcessTrusted()
        case "input": return CGPreflightListenEventAccess()
        case "screen": return CGPreflightScreenCaptureAccess()
        default: return false
        }
    }
}

// The macOS screenshot hotkeys (⇧⌘4 is 30, ⇧⌘5 is 184) and the globe key's "Press to" setting.
enum Shortcuts {
    private static let hotkeys = "com.apple.symbolichotkeys" as CFString
    private static let hiToolbox = "com.apple.HIToolbox" as CFString
    private static let screenshotIDs: [(id: String, parameters: [Int])] = [
        ("30", [52, 21, 1_179_648]),
        ("184", [53, 23, 1_179_648]),
    ]

    private static func read(_ key: String, _ domain: CFString) -> Any? {
        CFPreferencesAppSynchronize(domain)
        return CFPreferencesCopyAppValue(key as CFString, domain)
    }

    // An id missing from the dictionary is on: that's macOS's default.
    static func screenshotsClash() -> Bool {
        let all = read("AppleSymbolicHotKeys", hotkeys) as? [String: Any] ?? [:]
        return screenshotIDs.contains { entry in
            let item = all[entry.id] as? [String: Any]
            return (item?["enabled"] as? Bool) ?? true
        }
    }

    // 0 is Do Nothing; anything else (input source, emoji, dictation) grabs fn too.
    static func globeClash() -> Bool {
        (read("AppleFnUsageType", hiToolbox) as? Int) ?? 1 != 0
    }

    static func fix(_ id: String) {
        switch id {
        case "screenshots":
            var all = read("AppleSymbolicHotKeys", hotkeys) as? [String: Any] ?? [:]
            for entry in screenshotIDs {
                var item = all[entry.id] as? [String: Any]
                    ?? ["value": ["parameters": entry.parameters, "type": "standard"]]
                item["enabled"] = false
                all[entry.id] = item
            }
            write("AppleSymbolicHotKeys", all, hotkeys)
        case "globe":
            write("AppleFnUsageType", 0, hiToolbox)
        default:
            return
        }
        applySettings()
        // `activateSettings` may change or vanish in a later macOS; the page reads the result and offers Settings.
        Permissions.report()
    }

    private static func write(_ key: String, _ value: Any, _ domain: CFString) {
        CFPreferencesSetValue(key as CFString, value as CFPropertyList, domain, kCFPreferencesCurrentUser, kCFPreferencesAnyHost)
        CFPreferencesSynchronize(domain, kCFPreferencesCurrentUser, kCFPreferencesAnyHost)
    }

    // Tells the running system to reload keyboard shortcuts without logging out.
    private static func applySettings() {
        let tool = "/System/Library/PrivateFrameworks/SystemAdministration.framework/Resources/activateSettings"
        guard FileManager.default.isExecutableFile(atPath: tool) else { return }
        let task = Process()
        task.executableURL = URL(fileURLWithPath: tool)
        task.arguments = ["-u"]
        task.standardOutput = FileHandle.nullDevice
        task.standardError = FileHandle.nullDevice
        if (try? task.run()) != nil { task.waitUntilExit() }
    }
}

// The panel's rounded oat card, like the cursor pills but roomier.
final class GuideBack: NSView {
    override var isFlipped: Bool { true }
    override func draw(_ dirtyRect: NSRect) {
        let rect = bounds.insetBy(dx: 0.5, dy: 0.5)
        let body = NSBezierPath(roundedRect: rect, xRadius: 16, yRadius: 16)
        NSGradient(starting: Pill.top, ending: Pill.bottom)?.draw(in: body, angle: 90)
        Pill.border.setStroke()
        body.lineWidth = 1
        body.stroke()
    }
}

// Bitties' icon and name. Dragging it hands System Settings the app bundle, like dragging it from Finder.
final class DragPill: NSView, NSDraggingSource {
    let url: URL
    let icon: NSImage
    var hot = false { didSet { needsDisplay = true } }
    var dragging = false { didSet { needsDisplay = true } }

    init(frame: NSRect, url: URL) {
        self.url = url
        icon = NSWorkspace.shared.icon(forFile: url.path)
        super.init(frame: frame)
        setAccessibilityElement(true)
        setAccessibilityRole(.button)
        setAccessibilityLabel("Bitties app. Drag into the list above.")
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }

    required init?(coder: NSCoder) { nil }
    override var isFlipped: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func resetCursorRects() { addCursorRect(bounds, cursor: dragging ? .closedHand : .openHand) }
    override func mouseEntered(with event: NSEvent) { hot = true }
    override func mouseExited(with event: NSEvent) { hot = false }

    override func draw(_ dirtyRect: NSRect) {
        let rect = bounds.insetBy(dx: 1, dy: 1)
        let body = NSBezierPath(roundedRect: rect, xRadius: 12, yRadius: 12)
        Pill.paper.setFill()
        body.fill()
        (hot || dragging ? Pill.accent : Pill.border).setStroke()
        body.lineWidth = hot || dragging ? 2 : 1
        body.stroke()
        let side = bounds.height - 16
        icon.draw(in: NSRect(x: 10, y: 8, width: side, height: side), from: .zero, operation: .sourceOver,
                  fraction: dragging ? 0.35 : 1, respectFlipped: true, hints: nil)
        let label = NSAttributedString(string: "Bitties", attributes: [.font: Guide.font(13, .bold), .foregroundColor: Pill.ink])
        let size = label.size()
        label.draw(at: NSPoint(x: 10 + side + 8, y: (bounds.height - size.height) / 2))
    }

    override func mouseDown(with event: NSEvent) {
        let item = NSDraggingItem(pasteboardWriter: url as NSURL)
        let image = NSImage(size: NSSize(width: 64, height: 64))
        image.lockFocus()
        icon.draw(in: NSRect(x: 0, y: 0, width: 64, height: 64))
        image.unlockFocus()
        let point = convert(event.locationInWindow, from: nil)
        item.setDraggingFrame(NSRect(x: point.x - 32, y: point.y - 32, width: 64, height: 64), contents: image)
        dragging = true
        window?.invalidateCursorRects(for: self)
        beginDraggingSession(with: [item], event: event, source: self)
    }

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
        context == .outsideApplication ? [.copy, .link, .generic] : []
    }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        dragging = false
        window?.invalidateCursorRects(for: self)
    }
}

// A floating panel under the System Settings window while one Privacy pane is open; gone once access is granted.
final class Guide {
    static let settingsID = "com.apple.systempreferences"
    private static var current: Guide?

    let kind: String
    private let panel: NSPanel
    private let title = NSTextField(labelWithString: "")
    private let body = NSTextField(wrappingLabelWithString: "")
    private var pill: DragPill?
    private var timer: Timer?
    private var seen = false
    private var missing = 0
    private var done = false
    private var dragging: Bool { pill?.dragging ?? false }

    static func font(_ size: CGFloat, _ weight: NSFont.Weight) -> NSFont {
        let base = NSFont.systemFont(ofSize: size, weight: weight)
        guard let rounded = base.fontDescriptor.withDesign(.rounded) else { return base }
        return NSFont(descriptor: rounded, size: size) ?? base
    }

    static func start(kind: String, app: String) {
        stop()
        guard ["accessibility", "input", "screen"].contains(kind) else { return }
        let url = app.hasSuffix(".app") && FileManager.default.fileExists(atPath: app) ? URL(fileURLWithPath: app) : nil
        let guide = Guide(kind: kind, app: url)
        current = guide
        guide.timer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { _ in guide.tick() }
        guide.tick()
    }

    static func stop() {
        guard let guide = current else { return }
        current = nil
        guide.timer?.invalidate()
        guide.show(false)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { guide.panel.orderOut(nil) }
    }

    private init(kind: String, app: URL?) {
        self.kind = kind
        let size = NSSize(width: app != nil ? 452 : 320, height: 80)
        panel = NSPanel(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.level = .floating
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        panel.alphaValue = 0
        let back = GuideBack(frame: NSRect(origin: .zero, size: size))
        panel.contentView = back
        var textX: CGFloat = 18
        if let app {
            let pill = DragPill(frame: NSRect(x: 12, y: 12, width: 132, height: 56), url: app)
            back.addSubview(pill)
            self.pill = pill
            textX = 12 + 132 + 14
        }
        title.font = Guide.font(13, .bold)
        title.textColor = Pill.ink
        body.font = Guide.font(12, .regular)
        body.textColor = Pill.ink.withAlphaComponent(0.7)
        body.maximumNumberOfLines = 2
        let width = size.width - textX - 14
        title.frame = NSRect(x: textX, y: 14, width: width, height: 18)
        body.frame = NSRect(x: textX, y: 34, width: width, height: 34)
        for field in [title, body] {
            field.lineBreakMode = .byWordWrapping
            back.addSubview(field)
        }
        // Settings opens without a macOS dialog first, so Bitties usually isn't in the list yet.
        title.stringValue = app != nil ? "Drag me into the list above." : "Add me to the list above."
        body.stringValue = kind == "screen"
            ? "Use Screen & System Audio Recording, not the audio-only list."
            : app != nil ? "Already there? Just switch me on." : "Press + under the list and pick Bitties."
        panel.setAccessibilityLabel("Bitties permission guide")
    }

    // The biggest System Settings window, in AppKit coordinates (origin bottom-left of the main screen).
    private func settingsFrame() -> NSRect? {
        let pids = Set(NSRunningApplication.runningApplications(withBundleIdentifier: Guide.settingsID).map(\.processIdentifier))
        guard !pids.isEmpty, let main = NSScreen.screens.first else { return nil }
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
        let rects: [NSRect] = list.compactMap { window in
            guard (window[kCGWindowLayer as String] as? Int) == 0,
                  let pid = window[kCGWindowOwnerPID as String] as? Int32, pids.contains(pid),
                  let bounds = window[kCGWindowBounds as String] as? [String: Double],
                  (bounds["Width"] ?? 0) > 300, (bounds["Height"] ?? 0) > 200 else { return nil }
            let (x, y, w, h) = (bounds["X"] ?? 0, bounds["Y"] ?? 0, bounds["Width"] ?? 0, bounds["Height"] ?? 0)
            return NSRect(x: x, y: main.frame.maxY - y - h, width: w, height: h)
        }
        return rects.max { $0.width * $0.height < $1.width * $1.height }
    }

    // Under the window, centred on its content side (right of the sidebar); inside its bottom edge if there's no room below.
    private func place(_ window: NSRect) {
        let size = panel.frame.size
        let screen = NSScreen.screens.first { $0.frame.intersects(window) }?.visibleFrame ?? window
        let sidebar: CGFloat = window.width > 640 ? 220 : 0
        var x = window.minX + sidebar + (window.width - sidebar - size.width) / 2
        var y = window.minY - size.height - 10
        if y < screen.minY { y = window.minY + 14 }
        x = min(max(x, screen.minX + 8), screen.maxX - size.width - 8)
        y = min(max(y, screen.minY + 8), screen.maxY - size.height - 8)
        let frame = NSRect(origin: NSPoint(x: x.rounded(), y: y.rounded()), size: size)
        if frame != panel.frame { panel.setFrame(frame, display: true) }
    }

    private func show(_ on: Bool) {
        let target: CGFloat = on ? 1 : 0
        if panel.alphaValue == target { return }
        if on { panel.orderFrontRegardless() }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.18
            panel.animator().alphaValue = target
        }
    }

    private func tick() {
        if done { return }
        if Permissions.granted(kind) {
            done = true
            title.stringValue = "All set!"
            body.stringValue = "You can close System Settings."
            pill?.isHidden = true
            Permissions.report()
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.6) { if Guide.current === self { Guide.stop() } }
            return
        }
        guard let window = settingsFrame() else {
            missing += 1
            // Settings closed after it was up, or never opened within a minute: nothing left to guide.
            if !dragging && ((seen && missing > 8) || missing > 240) { Guide.stop() }
            if !dragging { show(false) }
            return
        }
        missing = 0
        seen = true
        place(window)
        let front = NSWorkspace.shared.frontmostApplication?.bundleIdentifier
        show(dragging || front == Guide.settingsID || front == nil)
    }
}
