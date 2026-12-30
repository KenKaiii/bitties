// Clipboard tools: clean copied links and shrink copied images (with Rust's help), paste as plain text.
import AppKit
import ApplicationServices
import ImageIO

// Polls the clipboard while "Clean copied links" or "Shrink copied images" is on. Rust decides:
// it cleans the link (`set-link`) or picks the image's new size and format (`shrink-image`).
final class CopyWatcher {
    // Image formats a plain image copy carries; anything more (a web page's URL, a file) is left alone.
    private static let imageTypes: Set<String> = [
        "public.png", "public.tiff", "Apple PNG pasteboard type", "NeXT TIFF v4.0 pasteboard type",
    ]
    private static let maxImageBytes = 64 * 1024 * 1024
    private var timer: Timer?
    private var lastSeen = NSPasteboard.general.changeCount

    var links = false {
        didSet { update() }
    }
    var images = false {
        didSet { update() }
    }

    private func update() {
        links || images ? start() : stop()
    }

    private func start() {
        guard timer == nil else { return }
        // Only copies made from now on; whatever is on the clipboard already is left alone.
        lastSeen = NSPasteboard.general.changeCount
        let timer = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in self?.tick() }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    private func stop() {
        timer?.invalidate()
        timer = nil
    }

    private func tick() {
        let pasteboard = NSPasteboard.general
        let count = pasteboard.changeCount
        guard count != lastSeen else { return }
        lastSeen = count
        guard count != ownChangeCount, !transientChangeCounts.contains(count) else { return }
        // Password managers and Keys mark their copies; those are never read.
        guard allowsClipboardRead(pasteboard),
              let items = pasteboard.pasteboardItems, items.count == 1 else { return }
        if images, let image = Self.loneImage(items[0]) {
            emit("image-copied", ["text": "\(count) \(image.width) \(image.height) \(image.alpha ? 1 : 0)"])
            return
        }
        guard links, let text = pasteboard.string(forType: .string) else { return }
        let link = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard link.count <= 8192,
              !link.contains(where: \.isWhitespace),
              let scheme = URL(string: link)?.scheme?.lowercased(),
              scheme == "http" || scheme == "https" else { return }
        emit("link-copied", ["text": "\(count) \(link)"])
    }

    // Pixel size and transparency of an item holding only a PNG or TIFF; read from the header, not decoded.
    private static func loneImage(_ item: NSPasteboardItem) -> (width: Int, height: Int, alpha: Bool)? {
        guard !item.types.isEmpty, item.types.allSatisfy({ imageTypes.contains($0.rawValue) }),
              let data = item.data(forType: .png) ?? item.data(forType: .tiff),
              data.count <= maxImageBytes,
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int else { return nil }
        return (width, height, properties[kCGImagePropertyHasAlpha] as? Bool ?? true)
    }

    // Skipped when something else was copied while Rust was cleaning.
    func replace(changeCount: Int, with link: String) {
        guard NSPasteboard.general.changeCount == changeCount else { return }
        clipboardHistory.forget(changeCount: changeCount)
        writePasteboard { pasteboard in
            pasteboard.setString(link, forType: .string)
            pasteboard.setString(link, forType: .URL)
        }
        lastSeen = NSPasteboard.general.changeCount
    }
}

enum PlainPaste {
    private static let restoreAfter: TimeInterval = 0.5
    private static let releaseTimeout: TimeInterval = 1

    // Pastes the clipboard's plain text, then puts every original format back.
    static func paste() {
        let pasteboard = NSPasteboard.general
        let original = pasteboard.changeCount
        guard allowsClipboardRead(pasteboard) else {
            emit("plain-error", ["message": "Protected copy. Use regular paste instead."])
            return
        }
        guard let text = pasteboard.string(forType: .string) else {
            Sfx.shared.play(.soft)
            emit("plain-error", ["message": "There's no text on the clipboard to paste."])
            return
        }
        guard AXIsProcessTrusted() else {
            emit("plain-error", ["message": "Allow Bitties under Accessibility to paste."])
            return
        }
        let saved = (pasteboard.pasteboardItems ?? []).map { item in
            item.types.compactMap { type in item.data(forType: type).map { (type, $0) } }
        }
        guard pasteboard.changeCount == original, !saved.isEmpty else {
            emit("plain-error", ["message": "Clipboard changed. Try again."])
            return
        }
        var written = false
        writePasteboard(transient: true) { written = $0.setString(text, forType: .string) }
        let ours = pasteboard.changeCount
        whenModifiersReleased(since: Date()) {
            guard pasteboard.changeCount == ours else { return }
            let pasted = written && pasteIntoFrontApp()
            if pasted { emit("plain-pasted") }
            else { emit("plain-error", ["message": "Couldn't paste. Try regular paste instead."]) }
            DispatchQueue.main.asyncAfter(deadline: .now() + (pasted ? restoreAfter : 0)) {
                // Something new was copied meanwhile: that wins.
                guard pasteboard.changeCount == ours else { return }
                let items = saved.map { pairs in
                    let item = NSPasteboardItem()
                    for (type, data) in pairs { item.setData(data, forType: type) }
                    return item
                }
                writePasteboard(transient: true) { $0.writeObjects(items) }
            }
        }
    }

    // ⌥ and ⇧ still held from ⌥⇧⌘V would turn the ⌘V into something else in some apps.
    private static func whenModifiersReleased(since start: Date, _ action: @escaping () -> Void) {
        let held = CGEventSource.flagsState(.combinedSessionState).intersection([.maskAlternate, .maskShift])
        if held.isEmpty || Date().timeIntervalSince(start) > releaseTimeout {
            action()
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.02) { whenModifiersReleased(since: start, action) }
    }
}

// Sends ⌘V to whatever app has focus; needs Accessibility permission.
func pasteIntoFrontApp() -> Bool {
    guard AXIsProcessTrusted() else {
        Permissions.askOnce("accessibility")
        return false
    }
    let source = CGEventSource(stateID: .combinedSessionState)
    let vKey: CGKeyCode = 9
    guard let down = CGEvent(keyboardEventSource: source, virtualKey: vKey, keyDown: true),
          let up = CGEvent(keyboardEventSource: source, virtualKey: vKey, keyDown: false) else { return false }
    down.flags = .maskCommand
    up.flags = .maskCommand
    down.post(tap: .cghidEventTap)
    up.post(tap: .cghidEventTap)
    return true
}
