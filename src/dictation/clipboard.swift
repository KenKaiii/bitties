// Clipboard tools: clean copied links (with Rust's help) and paste as plain text.
import AppKit
import ApplicationServices

// Polls the clipboard while "Clean copied links" is on; Rust cleans the link and answers `set-link`.
final class LinkWatcher {
    private var timer: Timer?
    private var lastSeen = NSPasteboard.general.changeCount

    var enabled = false {
        didSet { enabled ? start() : stop() }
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
        guard count != ownChangeCount else { return }
        // Password managers and Keys mark their copies; those are never read.
        let types = pasteboard.types ?? []
        guard !types.contains(where: { skippedTypes.contains($0.rawValue) }),
              pasteboard.pasteboardItems?.count == 1,
              let text = pasteboard.string(forType: .string) else { return }
        let link = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard link.count <= 8192,
              !link.contains(where: \.isWhitespace),
              let scheme = URL(string: link)?.scheme?.lowercased(),
              scheme == "http" || scheme == "https" else { return }
        emit("link-copied", ["text": "\(count) \(link)"])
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
        guard let text = pasteboard.string(forType: .string) else {
            Sfx.shared.play(.soft)
            emit("plain-error", ["message": "There's no text on the clipboard to paste."])
            return
        }
        guard AXIsProcessTrusted() else {
            emit("plain-error", ["message": "Allow Bitties under Accessibility in System Settings › Privacy & Security to paste."])
            return
        }
        let saved = (pasteboard.pasteboardItems ?? []).map { item in
            item.types.compactMap { type in item.data(forType: type).map { (type, $0) } }
        }
        writePasteboard(transient: true) { $0.setString(text, forType: .string) }
        let ours = pasteboard.changeCount
        whenModifiersReleased(since: Date()) {
            guard pasteIntoFrontApp() else { return }
            emit("plain-pasted")
            DispatchQueue.main.asyncAfter(deadline: .now() + restoreAfter) {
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
