// "Remember what I copy": the last 50 copies, in memory only, and the ⌥⇧⌘H panel that pastes them.
import AppKit

final class HistoryItem {
    let text: String?
    let image: Data?
    let imageType: NSPasteboard.PasteboardType?
    var changeCount: Int
    private lazy var picture: NSImage? = image.flatMap { NSImage(data: $0) }

    init(text: String?, image: Data?, imageType: NSPasteboard.PasteboardType?, changeCount: Int) {
        self.text = text
        self.image = image
        self.imageType = imageType
        self.changeCount = changeCount
    }

    var thumbnail: NSImage? { picture }

    var title: String {
        if let text {
            let flat = text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
            return flat.count > 140 ? String(flat.prefix(139)) + "…" : flat
        }
        return "Image"
    }

    var detail: String {
        if let picture, let rep = picture.representations.first {
            return "Image \(rep.pixelsWide) × \(rep.pixelsHigh)"
        }
        let count = text?.count ?? 0
        return count == 1 ? "1 character" : "\(count) characters"
    }

    func matches(_ query: String) -> Bool {
        if query.isEmpty { return true }
        if let text, text.range(of: query, options: [.caseInsensitive, .diacriticInsensitive]) != nil { return true }
        return image != nil && "image".hasPrefix(query.lowercased())
    }

    func same(as other: HistoryItem) -> Bool {
        text == other.text && image == other.image
    }
}

final class ClipboardHistory {
    static let maxItems = 50
    static let maxText = 256 * 1024
    static let maxImageBytes = 20 * 1024 * 1024
    private var timer: Timer?
    private var lastSeen = NSPasteboard.general.changeCount
    private(set) var items: [HistoryItem] = []
    var onChange: () -> Void = {}

    var enabled = false {
        didSet {
            guard enabled != oldValue else { return }
            enabled ? start() : stop()
        }
    }

    private func start() {
        // Only copies made from now on.
        lastSeen = NSPasteboard.general.changeCount
        let timer = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in self?.tick() }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    private func stop() {
        timer?.invalidate()
        timer = nil
        items.removeAll()
        onChange()
    }

    private func tick() {
        let pasteboard = NSPasteboard.general
        let count = pasteboard.changeCount
        guard count != lastSeen else { return }
        lastSeen = count
        // Bitties' own short-lived swaps (paste as plain text) aren't copies.
        guard transientChangeCounts.remove(count) == nil else { return }
        guard allowsClipboardRead(pasteboard), pasteboard.types?.contains(.fileURL) == false else { return }
        var text = pasteboard.string(forType: .string)
        if let current = text, current.utf8.count > Self.maxText || current.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            text = nil
        }
        var image: (Data, NSPasteboard.PasteboardType)?
        for type in [NSPasteboard.PasteboardType.png, .tiff] {
            if let data = pasteboard.data(forType: type), data.count <= Self.maxImageBytes {
                image = (data, type)
                break
            }
        }
        guard text != nil || image != nil else { return }
        guard pasteboard.changeCount == count else { return }
        add(HistoryItem(text: text, image: image?.0, imageType: image?.1, changeCount: count))
    }

    // Copying the same thing again moves it to the top.
    private func add(_ item: HistoryItem) {
        items.removeAll { $0.same(as: item) }
        items.insert(item, at: 0)
        if items.count > Self.maxItems { items.removeLast(items.count - Self.maxItems) }
        var imageBytes = 0
        items = items.filter { entry in
            guard let data = entry.image else { return true }
            imageBytes += data.count
            return imageBytes <= Self.maxImageBytes
        }
        onChange()
    }

    // The link cleaner replaced this copy; the cleaned link is recorded instead.
    func forget(changeCount: Int) {
        items.removeAll { $0.changeCount == changeCount }
    }
}

// The cell for one copy: a thumbnail for images, then a one-line preview and what it is.
final class HistoryCell: NSTableCellView {
    private let thumb = NSImageView()
    private let title = NSTextField(labelWithString: "")
    private let detail = NSTextField(labelWithString: "")

    init() {
        super.init(frame: .zero)
        thumb.imageScaling = .scaleProportionallyUpOrDown
        thumb.wantsLayer = true
        thumb.layer?.cornerRadius = 3
        thumb.layer?.masksToBounds = true
        title.lineBreakMode = .byTruncatingTail
        title.font = .systemFont(ofSize: 13)
        detail.font = .systemFont(ofSize: 11)
        detail.textColor = .secondaryLabelColor
        for view in [thumb, title, detail] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        NSLayoutConstraint.activate([
            thumb.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            thumb.centerYAnchor.constraint(equalTo: centerYAnchor),
            thumb.widthAnchor.constraint(equalToConstant: 32),
            thumb.heightAnchor.constraint(equalToConstant: 32),
            title.leadingAnchor.constraint(equalTo: thumb.trailingAnchor, constant: 8),
            title.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
            title.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            detail.leadingAnchor.constraint(equalTo: title.leadingAnchor),
            detail.trailingAnchor.constraint(equalTo: title.trailingAnchor),
            detail.topAnchor.constraint(equalTo: title.bottomAnchor, constant: 1),
        ])
    }

    required init?(coder: NSCoder) { nil }

    func show(_ item: HistoryItem) {
        thumb.image = item.thumbnail ?? NSImage(systemSymbolName: "doc.plaintext", accessibilityDescription: nil)
        title.stringValue = item.title
        detail.stringValue = item.detail
        setAccessibilityLabel("\(item.title), \(item.detail)")
    }
}

final class HistoryPanel: NSObject, NSSearchFieldDelegate, NSTableViewDataSource, NSTableViewDelegate, NSWindowDelegate {
    private static let size = NSSize(width: 380, height: 420)
    private let history: ClipboardHistory
    private lazy var panel: KeyPanel = makePanel()
    private let search = NSSearchField()
    private let table = NSTableView()
    private let note = NSTextField(wrappingLabelWithString: "")
    private var shown: [HistoryItem] = []

    init(history: ClipboardHistory) {
        self.history = history
        super.init()
        history.onChange = { [weak self] in
            guard let self else { return }
            if !self.history.enabled {
                self.search.stringValue = ""
                self.shown.removeAll()
                self.table.reloadData()
            } else if self.panel.isVisible {
                self.reload()
            }
        }
    }

    func show() {
        search.stringValue = ""
        reload()
        panel.setFrameOrigin(Self.origin())
        panel.makeKeyAndOrderFront(nil)
        panel.makeFirstResponder(search)
        Sfx.shared.play(.open)
    }

    func close() {
        guard panel.isVisible else { return }
        panel.orderOut(nil)
    }

    static func origin() -> NSPoint {
        let mouse = NSEvent.mouseLocation
        let screen = NSScreen.screens.first { NSMouseInRect(mouse, $0.frame, false) } ?? NSScreen.main
        let bounds = screen?.visibleFrame ?? NSRect(origin: .zero, size: size)
        var origin = NSPoint(x: mouse.x + Pill.cursorGap, y: mouse.y - Pill.cursorGap - size.height)
        origin.x = min(max(origin.x, bounds.minX), bounds.maxX - size.width)
        origin.y = min(max(origin.y, bounds.minY), bounds.maxY - size.height)
        return origin
    }

    private func makePanel() -> KeyPanel {
        // Non-activating, so the app you were in stays in front and gets the paste.
        let panel = KeyPanel(
            contentRect: NSRect(origin: .zero, size: Self.size),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: true
        )
        panel.level = .popUpMenu
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.delegate = self

        let back = NSVisualEffectView(frame: NSRect(origin: .zero, size: Self.size))
        back.material = .popover
        back.state = .active
        back.wantsLayer = true
        back.layer?.cornerRadius = 12
        back.layer?.masksToBounds = true
        panel.contentView = back

        search.placeholderString = "Search what you copied"
        search.delegate = self
        search.focusRingType = .none
        search.setAccessibilityLabel("Search clipboard history")

        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("item"))
        table.addTableColumn(column)
        table.headerView = nil
        table.rowHeight = 44
        table.style = .plain
        table.backgroundColor = .clear
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.doubleAction = #selector(pasteSelected)
        table.setAccessibilityLabel("Copied items, newest first")
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.drawsBackground = false

        note.alignment = .center
        note.textColor = .secondaryLabelColor
        note.font = .systemFont(ofSize: 12)

        for view in [search, scroll, note] {
            view.translatesAutoresizingMaskIntoConstraints = false
            back.addSubview(view)
        }
        NSLayoutConstraint.activate([
            search.topAnchor.constraint(equalTo: back.topAnchor, constant: 12),
            search.leadingAnchor.constraint(equalTo: back.leadingAnchor, constant: 12),
            search.trailingAnchor.constraint(equalTo: back.trailingAnchor, constant: -12),
            scroll.topAnchor.constraint(equalTo: search.bottomAnchor, constant: 8),
            scroll.leadingAnchor.constraint(equalTo: back.leadingAnchor, constant: 4),
            scroll.trailingAnchor.constraint(equalTo: back.trailingAnchor, constant: -4),
            scroll.bottomAnchor.constraint(equalTo: back.bottomAnchor, constant: -8),
            note.centerYAnchor.constraint(equalTo: back.centerYAnchor),
            note.leadingAnchor.constraint(equalTo: back.leadingAnchor, constant: 24),
            note.trailingAnchor.constraint(equalTo: back.trailingAnchor, constant: -24),
        ])
        return panel
    }

    private func reload() {
        let query = search.stringValue.trimmingCharacters(in: .whitespaces)
        shown = history.items.filter { $0.matches(query) }
        table.reloadData()
        if !shown.isEmpty { table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false) }
        note.isHidden = !shown.isEmpty
        if !history.enabled {
            note.stringValue = "Turn on “Remember what I copy” in Clipboard."
        } else if history.items.isEmpty {
            note.stringValue = "Nothing copied yet."
        } else {
            note.stringValue = "No copies match."
        }
    }

    private func move(_ step: Int) {
        guard !shown.isEmpty else { return }
        let next = min(max(table.selectedRow + step, 0), shown.count - 1)
        table.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
        table.scrollRowToVisible(next)
    }

    @objc private func pasteSelected() {
        let row = table.selectedRow
        guard shown.indices.contains(row) else { return }
        let item = shown[row]
        close()
        writePasteboard { pasteboard in
            let entry = NSPasteboardItem()
            if let text = item.text { entry.setString(text, forType: .string) }
            if let image = item.image, let type = item.imageType { entry.setData(image, forType: type) }
            pasteboard.writeObjects([entry])
        }
        // A beat for the app you were in to take the keyboard back.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) {
            if pasteIntoFrontApp() { emit("history-pasted") }
        }
    }

    func controlTextDidChange(_ obj: Notification) {
        reload()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        switch selector {
        case #selector(NSResponder.moveUp(_:)): move(-1)
        case #selector(NSResponder.moveDown(_:)): move(1)
        case #selector(NSResponder.insertNewline(_:)): pasteSelected()
        case #selector(NSResponder.cancelOperation(_:)): close()
        default: return false
        }
        return true
    }

    func windowDidResignKey(_ notification: Notification) {
        close()
    }

    func numberOfRows(in tableView: NSTableView) -> Int {
        shown.count
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let id = NSUserInterfaceItemIdentifier("history-cell")
        let cell = tableView.makeView(withIdentifier: id, owner: nil) as? HistoryCell ?? {
            let cell = HistoryCell()
            cell.identifier = id
            return cell
        }()
        cell.show(shown[row])
        return cell
    }
}
