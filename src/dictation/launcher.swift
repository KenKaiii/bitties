// The ⌥Space launcher: every Bitties action in one palette. A lone badge letter runs its row after a beat.
import AppKit

struct LauncherItem {
    let id: String
    let name: String
    let letter: String
    let words: String
    var isSwitch = false

    // Higher is a better match; 0 is no match.
    func score(_ query: String) -> Int {
        let query = query.lowercased()
        let name = name.lowercased()
        if name.hasPrefix(query) { return 3 }
        if name.split(separator: " ").contains(where: { $0.hasPrefix(query) }) { return 2 }
        if name.contains(query) || words.contains(query) { return 1 }
        return 0
    }
}

let launcherItems = [
    LauncherItem(id: "area", name: "Screenshot an area", letter: "S", words: "screenshot capture drag snip"),
    LauncherItem(id: "window", name: "Screenshot a window", letter: "W", words: "screenshot capture window"),
    LauncherItem(id: "text", name: "Copy text from the screen", letter: "T", words: "ocr read qr link"),
    LauncherItem(id: "agent", name: "Shot for agents", letter: "A", words: "agent image path claude codex"),
    LauncherItem(id: "record", name: "Record an area", letter: "R", words: "video clip gif movie"),
    LauncherItem(id: "colour", name: "Pick a colour", letter: "C", words: "color hex eyedropper picker"),
    LauncherItem(id: "style", name: "Copy page style", letter: "F", words: "fonts colours css browser"),
    LauncherItem(id: "markdown", name: "Copy page as Markdown", letter: "M", words: "md page article browser"),
    LauncherItem(id: "plain", name: "Paste as plain text", letter: "V", words: "unformatted paste"),
    LauncherItem(id: "history", name: "Clipboard history", letter: "H", words: "copies recent paste"),
    LauncherItem(id: "pin", name: "Pin image on top", letter: "P", words: "float image sticky"),
    LauncherItem(id: "keep-awake", name: "Keep awake", letter: "K", words: "caffeine sleep", isSwitch: true),
    LauncherItem(id: "dark-mode", name: "Dark mode", letter: "D", words: "theme light night", isSwitch: true),
    LauncherItem(id: "share-safe", name: "Share-safe mode", letter: "X", words: "screen share meeting zoom", isSwitch: true),
    LauncherItem(id: "open", name: "Open Bitties", letter: "B", words: "window app settings"),
]

// The app's small keycap (`.small-caps kbd`): paper cap, ink outline and a 2 pt ink edge below.
// Armed, it's pressed: tomato, sunk into its edge.
final class KeycapView: NSView {
    private static func colour(light: NSColor, dark: NSColor) -> NSColor {
        NSColor(name: nil) { $0.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? dark : light }
    }
    private static let paper = colour(light: Pill.paper, dark: NSColor(srgbRed: 0.115, green: 0.09, blue: 0.07, alpha: 1))
    private static let ink = colour(light: Pill.ink, dark: NSColor(srgbRed: 0.942, green: 0.919, blue: 0.882, alpha: 1))
    private static let accent = colour(light: Pill.accent, dark: NSColor(srgbRed: 0.923, green: 0.475, blue: 0.335, alpha: 1))
    private static let accentInk = colour(light: Pill.paper, dark: NSColor(srgbRed: 0.117, green: 0.075, blue: 0.057, alpha: 1))
    static let side: CGFloat = 24
    static let depth: CGFloat = 2

    var letter = "" { didSet { needsDisplay = true } }
    var pressed = false { didSet { needsDisplay = true } }

    override var intrinsicContentSize: NSSize { NSSize(width: Self.side, height: Self.side + Self.depth) }

    override func draw(_ dirtyRect: NSRect) {
        let cap = NSRect(x: 0, y: pressed ? 0 : Self.depth, width: Self.side, height: Self.side)
        let radius: CGFloat = 6
        if !pressed {
            Self.ink.setFill()
            NSBezierPath(roundedRect: cap.offsetBy(dx: 0, dy: -Self.depth), xRadius: radius, yRadius: radius).fill()
        }
        let body = NSBezierPath(roundedRect: cap.insetBy(dx: 0.75, dy: 0.75), xRadius: radius - 0.75, yRadius: radius - 0.75)
        (pressed ? Self.accent : Self.paper).setFill()
        body.fill()
        (pressed ? Self.accent : Self.ink).setStroke()
        body.lineWidth = 1.5
        body.stroke()

        // Centred on the glyph's own ink, so caps sit dead centre whatever the font's metrics.
        let text = NSAttributedString(string: letter, attributes: [
            .font: NSFont.systemFont(ofSize: 12, weight: .semibold),
            .foregroundColor: pressed ? Self.accentInk : Self.ink,
        ])
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        let line = CTLineCreateWithAttributedString(text)
        let ink = CTLineGetImageBounds(line, context)
        context.textPosition = CGPoint(x: (cap.midX - ink.midX).rounded(), y: (cap.midY - ink.midY).rounded())
        CTLineDraw(line, context)
    }
}

// Hover and the keyboard share one selection, drawn as a soft rounded row clear of the scroller.
final class LauncherRowView: NSTableRowView {
    static let gutter: CGFloat = 12

    override var isEmphasized: Bool {
        get { false }
        set {}
    }

    override func drawSelection(in dirtyRect: NSRect) {
        let rect = NSRect(x: 4, y: 1, width: bounds.width - 4 - Self.gutter, height: bounds.height - 2)
        NSColor.labelColor.withAlphaComponent(0.1).setFill()
        NSBezierPath(roundedRect: rect, xRadius: 7, yRadius: 7).fill()
    }
}

// Moving the pointer over a row selects it, so the highlight always shows what Enter or a click runs.
// No scrollWheel override: one turns off AppKit's responsive (off-main-thread) scrolling.
final class LauncherTable: NSTableView {
    var onHover: (Int) -> Void = { _ in }
    // Set while the keyboard or a reload scrolls, so the row under a resting pointer doesn't steal the selection.
    var scrollingInCode = false
    private var pointerArea: NSTrackingArea?

    // .inVisibleRect follows scrolling by itself, so the area is added once, not on every scroll step.
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        guard pointerArea == nil else { return }
        let area = NSTrackingArea(rect: .zero, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: self)
        addTrackingArea(area)
        pointerArea = area
    }

    override func mouseMoved(with event: NSEvent) {
        hover(at: event.locationInWindow)
    }

    // Scrolling under a still pointer moves a new row beneath it.
    func followScrolling(in scroll: NSScrollView) {
        scroll.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(
            self, selector: #selector(clipMoved), name: NSView.boundsDidChangeNotification, object: scroll.contentView)
    }

    func scrollInCode(to row: Int) {
        scrollingInCode = true
        scrollRowToVisible(row)
        scrollingInCode = false
    }

    @objc private func clipMoved(_ notification: Notification) {
        guard !scrollingInCode, let window else { return }
        hover(at: window.mouseLocationOutsideOfEventStream)
    }

    private func hover(at windowPoint: NSPoint) {
        let point = convert(windowPoint, from: nil)
        // Rows scrolled out of view still have frames; only what's on screen counts.
        guard visibleRect.contains(point) else { return }
        let row = row(at: point)
        if row >= 0 { onHover(row) }
    }
}

// One row: the letter keycap, the name, and On/Off for switches.
final class LauncherCell: NSTableCellView {
    private let badge = KeycapView()
    private let name = NSTextField(labelWithString: "")
    private let state = NSTextField(labelWithString: "")

    init() {
        super.init(frame: .zero)
        badge.setAccessibilityElement(false)
        name.lineBreakMode = .byTruncatingTail
        name.font = .systemFont(ofSize: 13)
        state.font = .systemFont(ofSize: 11)
        state.textColor = .secondaryLabelColor
        state.alignment = .right
        for view in [badge, name, state] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        state.setContentHuggingPriority(.required, for: .horizontal)
        state.setContentCompressionResistancePriority(.required, for: .horizontal)
        NSLayoutConstraint.activate([
            badge.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            badge.centerYAnchor.constraint(equalTo: centerYAnchor),
            name.leadingAnchor.constraint(equalTo: badge.trailingAnchor, constant: 10),
            name.centerYAnchor.constraint(equalTo: centerYAnchor),
            state.leadingAnchor.constraint(greaterThanOrEqualTo: name.trailingAnchor, constant: 8),
            state.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -(LauncherRowView.gutter + 8)),
            state.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    required init?(coder: NSCoder) { nil }

    func show(_ item: LauncherItem, on: Bool?, armed: Bool) {
        badge.letter = item.letter
        badge.pressed = armed
        name.stringValue = item.name
        let stateText = item.isSwitch ? on.map { $0 ? "On" : "Off" } ?? "" : ""
        state.stringValue = stateText
        var label = "\(item.name), letter \(item.letter)"
        if !stateText.isEmpty { label += ", \(stateText)" }
        setAccessibilityLabel(label)
    }
}

final class LauncherPanel: NSObject, NSSearchFieldDelegate, NSTableViewDataSource, NSTableViewDelegate, NSWindowDelegate {
    private static let size = NSSize(width: 380, height: 420)
    private static let letterWait: TimeInterval = 0.38
    private lazy var panel: KeyPanel = makePanel()
    private let search = NSSearchField()
    private let table = LauncherTable()
    private let note = NSTextField(wrappingLabelWithString: "")
    private var shown: [LauncherItem] = []
    // In memory only: the last three rows run, shown first while the box is empty.
    private var recent: [String] = []
    private var switches: [String: Bool] = [:]
    private var armed: String?
    private var letterTimer: Timer?

    func toggle() {
        panel.isVisible ? close() : show()
    }

    func show() {
        // The panel (and the table's data source) must exist before the first reload selects row 0.
        panel.setFrameOrigin(HistoryPanel.origin())
        search.stringValue = ""
        reload()
        panel.makeKeyAndOrderFront(nil)
        panel.makeFirstResponder(search)
        Sfx.shared.play(.open)
    }

    func close() {
        disarm()
        guard panel.isVisible else { return }
        panel.orderOut(nil)
    }

    func setState(_ id: String, on: Bool) {
        switches[id] = on
        if panel.isVisible { table.reloadData() }
    }

    private func makePanel() -> KeyPanel {
        // Non-activating, so the app you were in stays in front for pastes and captures.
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

        search.placeholderString = "Type a letter, or search"
        search.delegate = self
        search.focusRingType = .none
        search.setAccessibilityLabel("Search Bitties")

        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("item"))
        table.addTableColumn(column)
        table.headerView = nil
        table.rowHeight = 36
        table.style = .plain
        table.backgroundColor = .clear
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.action = #selector(runClicked)
        table.setAccessibilityLabel("Bitties actions")
        table.onHover = { [weak self] row in self?.hover(row) }
        let scroll = NSScrollView()
        scroll.documentView = table
        table.followScrolling(in: scroll)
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
        disarm()
        let query = search.stringValue.trimmingCharacters(in: .whitespaces)
        let letter = query.count == 1 ? launcherItems.first { $0.letter.caseInsensitiveCompare(query) == .orderedSame } : nil
        if query.isEmpty {
            let first = recent.compactMap { id in launcherItems.first { $0.id == id } }
            shown = first + launcherItems.filter { !recent.contains($0.id) }
        } else {
            shown = launcherItems
                .map { ($0, $0.score(query)) }
                .filter { $0.1 > 0 }
                .sorted { $0.1 > $1.1 }
                .map(\.0)
            if let letter { shown = [letter] + shown.filter { $0.id != letter.id } }
        }
        armed = letter?.id
        table.reloadData()
        if !shown.isEmpty { table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false) }
        table.scrollInCode(to: 0)
        note.isHidden = !shown.isEmpty
        note.stringValue = "Nothing matches “\(query)”."
        // A lone letter runs unless another key follows within the beat.
        if let letter {
            let timer = Timer(timeInterval: Self.letterWait, repeats: false) { [weak self] _ in self?.run(letter) }
            RunLoop.main.add(timer, forMode: .common)
            letterTimer = timer
        }
    }

    private func disarm() {
        letterTimer?.invalidate()
        letterTimer = nil
        guard armed != nil else { return }
        armed = nil
        if panel.isVisible { table.reloadData() }
    }

    private func move(_ step: Int) {
        guard !shown.isEmpty else { return }
        let selected = table.selectedRow
        disarm()
        let next = min(max(selected + step, 0), shown.count - 1)
        table.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
        table.scrollInCode(to: next)
    }

    private func hover(_ row: Int) {
        guard row != table.selectedRow, shown.indices.contains(row) else { return }
        disarm()
        table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
    }

    private func runSelected() {
        let row = table.selectedRow
        guard shown.indices.contains(row) else { return }
        run(shown[row])
    }

    @objc private func runClicked() {
        let row = table.clickedRow
        guard shown.indices.contains(row) else { return }
        run(shown[row])
    }

    private func run(_ item: LauncherItem) {
        recent = Array(([item.id] + recent.filter { $0 != item.id }).prefix(3))
        close()
        // A beat for the app you were in to take the keyboard back.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) {
            emit("launch", ["text": item.id])
        }
    }

    func controlTextDidChange(_ obj: Notification) {
        reload()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        switch selector {
        case #selector(NSResponder.moveUp(_:)): move(-1)
        case #selector(NSResponder.moveDown(_:)): move(1)
        case #selector(NSResponder.insertNewline(_:)): runSelected()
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

    // Reused like the cells, so scrolling doesn't build a new row view for every row it shows.
    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let id = NSUserInterfaceItemIdentifier("launcher-row")
        if let reused = tableView.makeView(withIdentifier: id, owner: nil) as? LauncherRowView { return reused }
        let view = LauncherRowView()
        view.identifier = id
        return view
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let id = NSUserInterfaceItemIdentifier("launcher-cell")
        let cell = tableView.makeView(withIdentifier: id, owner: nil) as? LauncherCell ?? {
            let cell = LauncherCell()
            cell.identifier = id
            return cell
        }()
        let item = shown[row]
        cell.show(item, on: switches[item.id], armed: item.id == armed)
        return cell
    }
}
