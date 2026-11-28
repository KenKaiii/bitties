// ⌥⇧⌘5: drag an area, record it with ScreenCaptureKit, put the MP4 (or GIF) on the clipboard as a file.
import AVFoundation
import AppKit
import ImageIO
@preconcurrency import ScreenCaptureKit
import UniformTypeIdentifiers

final class Recorder: NSObject, SCStreamDelegate, SCStreamOutput, SCRecordingOutputDelegate, @unchecked Sendable {
    enum State { case idle, selecting, starting, recording, stopping }

    static let maxDuration: TimeInterval = 5 * 60
    private static let maxAge: TimeInterval = 24 * 60 * 60
    private static let gifFPS = 10.0
    private static let gifMaxWidth: CGFloat = 800

    // Set by `pref gif-clips on|off`.
    var gif = false
    private var state = State.idle
    private var selectors: [NSPanel] = []
    private var stream: SCStream?
    private var recording: SCRecordingOutput?
    private var file: URL?
    private var area = NSRect.zero
    private var startedAt = Date()
    private var limit: Timer?
    private lazy var pill = StopPill { [weak self] in self?.stop() }
    private let frames = DispatchQueue(label: "bitties.recorder.frames")

    static var directory: URL {
        FileManager.default.temporaryDirectory.appendingPathComponent("bitties-clips", isDirectory: true)
    }

    func toggle() {
        switch state {
        case .idle: beginSelection()
        case .selecting: _ = cancelSelection()
        case .recording: stop()
        case .starting, .stopping: break
        }
    }

    // Esc while dragging; true when there was a selection to cancel.
    func cancelSelection() -> Bool {
        guard state == .selecting else { return false }
        closeSelectors()
        state = .idle
        Sfx.shared.play(.soft)
        emit("record-cancelled")
        return true
    }

    private func beginSelection() {
        state = .selecting
        Sfx.shared.play(.open)
        let mouse = NSEvent.mouseLocation
        selectors = NSScreen.screens.map { screen in
            let panel = NSPanel(contentRect: screen.frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
            panel.isOpaque = false
            panel.backgroundColor = .clear
            panel.level = .screenSaver
            panel.hasShadow = false
            panel.hidesOnDeactivate = false
            panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
            panel.setFrame(screen.frame, display: false)
            let view = SelectionView(frame: NSRect(origin: .zero, size: screen.frame.size)) { [weak self] rect in
                self?.selected(rect, on: screen)
            }
            view.showsHint = NSMouseInRect(mouse, screen.frame, false)
            panel.contentView = view
            panel.orderFrontRegardless()
            return panel
        }
        NSCursor.crosshair.push()
        emit("record-selecting")
    }

    private func closeSelectors() {
        NSCursor.pop()
        for panel in selectors { panel.orderOut(nil) }
        selectors = []
    }

    // `rect` is in global AppKit coordinates; nil means the drag was too small to record.
    private func selected(_ rect: NSRect?, on screen: NSScreen) {
        guard state == .selecting else { return }
        closeSelectors()
        guard let rect else {
            state = .idle
            Sfx.shared.play(.soft)
            emit("record-cancelled")
            return
        }
        state = .starting
        area = rect
        let displayID = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID
        let screenFrame = screen.frame
        let scale = screen.backingScaleFactor
        Task { await self.start(rect: rect, screenFrame: screenFrame, scale: scale, displayID: displayID) }
    }

    private func start(rect: NSRect, screenFrame: NSRect, scale: CGFloat, displayID: CGDirectDisplayID?) async {
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
            guard let display = content.displays.first(where: { $0.displayID == displayID }) ?? content.displays.first else {
                throw RecorderError.message("Couldn't find the screen to record.")
            }
            // Bitties' own pill and overlays stay out of the clip.
            let own = content.applications.filter { $0.processID == ProcessInfo.processInfo.processIdentifier }
            let filter = SCContentFilter(display: display, excludingApplications: own, exceptingWindows: [])
            let config = SCStreamConfiguration()
            // sourceRect is in the display's points with a top-left origin.
            config.sourceRect = CGRect(x: rect.minX - screenFrame.minX, y: screenFrame.maxY - rect.maxY, width: rect.width, height: rect.height)
            // H.264 needs even dimensions.
            config.width = max(2, Int(rect.width * scale) / 2 * 2)
            config.height = max(2, Int(rect.height * scale) / 2 * 2)
            config.minimumFrameInterval = CMTime(value: 1, timescale: 30)
            config.showsCursor = true
            config.capturesAudio = false

            try FileManager.default.createDirectory(at: Self.directory, withIntermediateDirectories: true)
            Self.prune()
            let file = Self.directory.appendingPathComponent("clip-\(Int(Date().timeIntervalSince1970 * 1000)).mp4")
            let output = SCRecordingOutputConfiguration()
            output.outputURL = file
            output.outputFileType = .mp4
            output.videoCodecType = .h264

            let stream = SCStream(filter: filter, configuration: config, delegate: self)
            let recording = SCRecordingOutput(configuration: output, delegate: self)
            // A screen output too, so ScreenCaptureKit has somewhere to hand frames besides the file.
            try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: frames)
            try stream.addRecordingOutput(recording)
            try await stream.startCapture()
            DispatchQueue.main.async { self.started(stream: stream, recording: recording, file: file) }
        } catch {
            DispatchQueue.main.async { self.fail(error) }
        }
    }

    private func started(stream: SCStream, recording: SCRecordingOutput, file: URL) {
        self.stream = stream
        self.recording = recording
        self.file = file
        state = .recording
        startedAt = Date()
        Sfx.shared.play(.listen)
        pill.show(near: area, since: startedAt)
        limit = Timer.scheduledTimer(withTimeInterval: Self.maxDuration, repeats: false) { [weak self] _ in self?.stop() }
        emit("recording")
    }

    func stop() {
        guard state == .recording, let stream else { return }
        state = .stopping
        limit?.invalidate()
        limit = nil
        pill.hide()
        Sfx.shared.play(.stop)
        // The recording output finishes the file once the stream stops; its delegate delivers it.
        Task {
            do {
                try await stream.stopCapture()
            } catch {
                DispatchQueue.main.async { self.fail(error) }
            }
        }
    }

    func recordingOutputDidFinishRecording(_ recordingOutput: SCRecordingOutput) {
        DispatchQueue.main.async { self.finished() }
    }

    func recordingOutput(_ recordingOutput: SCRecordingOutput, didFailWithError error: Error) {
        DispatchQueue.main.async { self.fail(error) }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        DispatchQueue.main.async { self.fail(error) }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {}

    private func finished() {
        guard state == .stopping, let file else { return }
        reset()
        let makeGIF = gif
        Task {
            var clip = file
            if makeGIF {
                let gifFile = file.deletingPathExtension().appendingPathExtension("gif")
                do {
                    try await Self.writeGIF(from: file, to: gifFile)
                    try? FileManager.default.removeItem(at: file)
                    clip = gifFile
                } catch {
                    emit("capture-error", ["message": "Couldn't make a GIF, so the MP4 was copied instead: \(error.localizedDescription)"])
                }
            }
            let delivered = clip
            DispatchQueue.main.async {
                writePasteboard { $0.writeObjects([delivered as NSURL]) }
                copiedOverlay.show()
                emit("clip-done", ["text": delivered.path])
            }
        }
    }

    private func fail(_ error: Error) {
        guard state == .starting || state == .recording || state == .stopping else { return }
        if let stream, state == .recording {
            Task { try? await stream.stopCapture() }
        }
        if let file { try? FileManager.default.removeItem(at: file) }
        reset()
        Sfx.shared.play(.soft)
        emit("capture-error", ["message": Self.describe(error)])
    }

    private func reset() {
        state = .idle
        limit?.invalidate()
        limit = nil
        pill.hide()
        stream = nil
        recording = nil
        file = nil
    }

    private static func describe(_ error: Error) -> String {
        if case let RecorderError.message(text) = error { return text }
        let nsError = error as NSError
        if nsError.domain == SCStreamErrorDomain, nsError.code == SCStreamError.userDeclined.rawValue {
            return "Allow Bitties under Screen Recording in System Settings › Privacy & Security, then try again."
        }
        return "Recording failed: \(nsError.localizedDescription)"
    }

    // Clips older than a day are deleted when a new recording starts.
    private static func prune() {
        let cutoff = Date().addingTimeInterval(-maxAge)
        let files = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: [.contentModificationDateKey])) ?? []
        for file in files where file.lastPathComponent.hasPrefix("clip-") {
            let modified = (try? file.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate
            if let modified, modified < cutoff {
                try? FileManager.default.removeItem(at: file)
            }
        }
    }

    // 10 fps, at most 800 px wide, looping forever.
    static func writeGIF(from video: URL, to gif: URL) async throws {
        let asset = AVURLAsset(url: video)
        let seconds = try await asset.load(.duration).seconds
        let count = max(1, Int((seconds * gifFPS).rounded(.down)))
        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: gifMaxWidth, height: 10_000)
        let tolerance = CMTime(seconds: 0.5 / gifFPS, preferredTimescale: 600)
        generator.requestedTimeToleranceBefore = tolerance
        generator.requestedTimeToleranceAfter = tolerance
        guard let destination = CGImageDestinationCreateWithURL(gif as CFURL, UTType.gif.identifier as CFString, count, nil) else {
            throw RecorderError.message("Couldn't create the GIF file.")
        }
        CGImageDestinationSetProperties(destination, [kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFLoopCount: 0]] as CFDictionary)
        let frameProperties = [kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFDelayTime: 1 / gifFPS]] as CFDictionary
        for index in 0..<count {
            let time = CMTime(seconds: Double(index) / gifFPS, preferredTimescale: 600)
            let (image, _) = try await generator.image(at: time)
            CGImageDestinationAddImage(destination, image, frameProperties)
        }
        guard CGImageDestinationFinalize(destination) else {
            throw RecorderError.message("Couldn't finish writing the GIF.")
        }
    }
}

enum RecorderError: Error {
    case message(String)
}

// Full-screen, see-through panel content: drag to draw the area to record.
final class SelectionView: NSView {
    // Only the screen under the mouse says what to do, so the hint isn't repeated on every display.
    var showsHint = false
    private static let hint = "Drag to record an area  ·  Esc to cancel" as NSString
    private let onDone: (NSRect?) -> Void
    private var start: NSPoint?
    private var current: NSPoint?

    init(frame: NSRect, onDone: @escaping (NSRect?) -> Void) {
        self.onDone = onDone
        super.init(frame: frame)
    }

    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: .crosshair)
    }

    private var selection: NSRect? {
        guard let start, let current else { return nil }
        return NSRect(x: min(start.x, current.x), y: min(start.y, current.y), width: abs(current.x - start.x), height: abs(current.y - start.y))
    }

    override func mouseDown(with event: NSEvent) {
        start = convert(event.locationInWindow, from: nil)
        current = start
        needsDisplay = true
    }

    override func mouseDragged(with event: NSEvent) {
        current = convert(event.locationInWindow, from: nil)
        needsDisplay = true
    }

    override func mouseUp(with event: NSEvent) {
        current = convert(event.locationInWindow, from: nil)
        guard let rect = selection, rect.width >= 8, rect.height >= 8, let window else {
            onDone(nil)
            return
        }
        onDone(rect.offsetBy(dx: window.frame.minX, dy: window.frame.minY))
    }

    override func rightMouseDown(with event: NSEvent) {
        onDone(nil)
    }

    override func draw(_ dirtyRect: NSRect) {
        // Dark enough to read as "Bitties is waiting" even over a dark desktop.
        NSColor.black.withAlphaComponent(0.32).setFill()
        bounds.fill()
        guard let rect = selection else {
            if showsHint { drawHint() }
            return
        }
        NSColor.clear.setFill()
        rect.fill(using: .copy)
        let outline = NSBezierPath(rect: rect.insetBy(dx: -0.5, dy: -0.5))
        outline.lineWidth = 1.5
        Pill.accent.setStroke()
        outline.stroke()
    }

    // The same pill as the "copied" overlay, centred on the screen until the drag starts.
    private func drawHint() {
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 14, weight: .semibold),
            .foregroundColor: Pill.ink,
        ]
        let text = Self.hint.size(withAttributes: attributes)
        let size = NSSize(width: ceil(text.width) + 36, height: 36)
        let pill = NSRect(x: (bounds.width - size.width) / 2, y: (bounds.height - size.height) / 2, width: size.width, height: size.height)
        Pill.drawBody(in: pill)
        Self.hint.draw(at: NSPoint(x: pill.minX + 18, y: pill.midY - text.height / 2), withAttributes: attributes)
    }
}

// Little "● Stop 0:12" pill just below the recorded area; clicking it ends the recording.
final class StopPill {
    private static let size = NSSize(width: 104, height: Pill.height)
    private let panel: NSPanel
    private let view: StopView
    private var timer: Timer?

    init(onStop: @escaping () -> Void) {
        panel = Pill.makePanel(size: Self.size)
        panel.ignoresMouseEvents = false
        view = StopView(frame: NSRect(origin: .zero, size: Self.size), onStop: onStop)
        panel.contentView = view
    }

    func show(near area: NSRect, since start: Date) {
        let screen = NSScreen.screens.first { $0.frame.intersects(area) } ?? NSScreen.main
        let bounds = screen?.visibleFrame ?? .infinite
        var origin = NSPoint(x: area.maxX - Self.size.width, y: area.minY - Pill.cursorGap - Self.size.height)
        if origin.y < bounds.minY { origin.y = area.maxY + Pill.cursorGap }
        if origin.y + Self.size.height > bounds.maxY { origin.y = area.maxY - Pill.cursorGap - Self.size.height }
        origin.x = min(max(origin.x, bounds.minX), bounds.maxX - Self.size.width)
        panel.setFrameOrigin(origin)
        view.start = start
        view.needsDisplay = true
        panel.orderFrontRegardless()
        timer?.invalidate()
        let timer = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in self?.view.needsDisplay = true }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    func hide() {
        timer?.invalidate()
        timer = nil
        panel.orderOut(nil)
    }
}

final class StopView: NSView {
    var start = Date()
    private let onStop: () -> Void
    private let attributes: [NSAttributedString.Key: Any]

    init(frame: NSRect, onStop: @escaping () -> Void) {
        self.onStop = onStop
        let base = NSFont.monospacedDigitSystemFont(ofSize: 13, weight: .semibold)
        attributes = [.font: base, .foregroundColor: Pill.ink]
        super.init(frame: frame)
        setAccessibilityRole(.button)
        setAccessibilityLabel("Stop recording")
    }

    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseUp(with event: NSEvent) {
        onStop()
    }

    override func draw(_ dirtyRect: NSRect) {
        Pill.drawBody(in: bounds)
        let dot = NSRect(x: 10, y: (bounds.height - 12) / 2, width: 12, height: 12)
        NSColor.systemRed.setFill()
        NSBezierPath(roundedRect: dot, xRadius: 3, yRadius: 3).fill()
        let elapsed = Int(Date().timeIntervalSince(start))
        let text = String(format: "Stop %d:%02d", elapsed / 60, elapsed % 60) as NSString
        let size = text.size(withAttributes: attributes)
        text.draw(at: NSPoint(x: dot.maxX + 8, y: (bounds.height - size.height) / 2), withAttributes: attributes)
    }
}
