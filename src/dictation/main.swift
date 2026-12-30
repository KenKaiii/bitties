// Bitties dictation helper: hold fn to dictate, release to paste.
// Talks to the Rust main process with one JSON object per stdout line; exits when stdin closes.
import AVFoundation
import AppKit
import ApplicationServices
import Speech

setvbuf(stdout, nil, _IOLBF, 0)

func emit(_ event: String, _ fields: [String: String] = [:]) {
    var object = fields
    object["event"] = event
    guard let data = try? JSONSerialization.data(withJSONObject: object),
          let line = String(data: data, encoding: .utf8) else { return }
    print(line)
}

// changeCount of the helper's own latest clipboard write; the link watcher leaves those alone.
var ownChangeCount = -1
// Bitties' short-lived clipboard swaps, which clipboard history skips.
var transientChangeCounts = Set<Int>()
// Replaces the clipboard on the main queue and remembers the write as the helper's own.
func writePasteboard(transient: Bool = false, _ write: (NSPasteboard) -> Void) {
    let pasteboard = NSPasteboard.general
    pasteboard.clearContents()
    write(pasteboard)
    ownChangeCount = pasteboard.changeCount
    if transient {
        transientChangeCounts.insert(ownChangeCount)
        if transientChangeCounts.count > 16 { transientChangeCounts.removeFirst() }
    }
}

let functionKeyCode: Int64 = 63
let fourKeyCode: Int64 = 21
let fiveKeyCode: Int64 = 23
let twoKeyCode: Int64 = 19
let escapeKeyCode: Int64 = 53
let spaceKeyCode: Int64 = 49
// Ignore quick taps and fn+key combos (fn+arrows etc.) so audio isn't muted for them.
let holdDelay: TimeInterval = 0.2
// Hands-free: a second fn tap this soon after a quick one starts dictation without holding;
// it finishes by itself after 5 minutes. Same numbers as src/handsfree.rs.
let doubleTapWindow: TimeInterval = 0.35
let handsFreeLimit: TimeInterval = 5 * 60
// Gives up if the speech model never finishes the final result.
let finalResultTimeout: TimeInterval = 8

// State is only touched on the main queue; async work hops back there before using it.
final class Dictation: @unchecked Sendable {
    enum Phase { case idle, listening, finishing, tidying }

    private let engine = AVAudioEngine()
    private var locale = Locale(identifier: "en_US")
    // The chosen language id ("" follows the Mac), and which prepare() is the latest.
    private var language: String?
    private var generation = 0
    private var analyzerFormat: AVAudioFormat?
    private var phase = Phase.idle
    private var session = 0
    private var handsFree = false
    private var mutedByUs = false
    private var input: AsyncStream<AnalyzerInput>.Continuation?
    private var analyzer: SpeechAnalyzer?
    private var pipeline: Task<String, Error>?
    // Loudest sample this session; macOS feeds silence instead of failing when mic access is denied.
    private let peakLock = NSLock()
    private var peak: Float = 0
    private let meter = LevelMeter()
    private lazy var overlay = WaveOverlay(meter: meter)

    // `language <id>` from Bitties, sent at start and whenever the picker changes; main queue.
    func setLanguage(_ id: String) {
        guard id != language else { return }
        language = id
        generation += 1
        let latest = generation
        Task { await prepare(id, generation: latest) }
    }

    // The Mac's language, or the Region's accent of it (US English, region Australia hears en_AU), but
    // only on an exact match: Apple maps English + Germany to South African English.
    private static func systemLocale(in supported: [Locale]) async -> Locale? {
        let current = Locale.current
        if let regional = supported.first(where: {
            $0.language.languageCode == current.language.languageCode && $0.region == current.region
        }) {
            return regional
        }
        return await SpeechTranscriber.supportedLocale(equivalentTo: current)
    }

    // Tells the page which languages it can offer, by name in the Mac's own language.
    private static func reportLanguages(_ supported: [Locale], current: Locale, system: Locale?) {
        let named = supported
            .map { $0.identifier }
            .filter { id in id.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "_" || $0 == "-") } }
            .map { ["id": $0, "name": Locale.current.localizedString(forIdentifier: $0) ?? $0] }
            .sorted { $0["name"]!.localizedStandardCompare($1["name"]!) == .orderedAscending }
        let state: [String: Any] = [
            "languages": named,
            "current": current.identifier,
            "system": system?.identifier ?? "",
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: state, options: [.sortedKeys]),
              let text = String(data: data, encoding: .utf8) else { return }
        emit("languages", ["text": text])
    }

    // Uses the chosen language (or the Mac's) and makes sure Apple's on-device speech model is installed.
    private func prepare(_ id: String, generation latest: Int) async {
        let supported = await SpeechTranscriber.supportedLocales
        let system = await Self.systemLocale(in: supported)
        let chosen = id.isEmpty ? nil : supported.first { $0.identifier == id }
        let switched = await MainActor.run { () -> (previous: Locale, next: Locale)? in
            guard latest == generation else { return nil }
            let previous = locale
            locale = chosen ?? system ?? previous
            return (previous, locale)
        }
        guard let (previous, next) = switched else { return }
        Self.reportLanguages(supported, current: next, system: system)
        let transcriber = makeTranscriber(next)
        let isLatest = { await MainActor.run { latest == self.generation } }
        do {
            if await AssetInventory.status(forModules: [transcriber]) != .installed,
               let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
                await MainActor.run { speechModel = "preparing" }
                emit("preparing")
                try await request.downloadAndInstall()
                emit("ready")
            }
            // A newer pick that's still downloading owns the status.
            guard await isLatest() else { return }
            await MainActor.run { speechModel = "ready" }
            // Only the language in use keeps its model reserved, so switching never runs out of slots.
            if previous != next, await AssetInventory.reservedLocales.contains(previous) {
                _ = await AssetInventory.release(reservedLocale: previous)
            }
        } catch {
            await MainActor.run { speechModel = "failed" }
            emit("error", ["message": "Couldn't download Apple's speech model: \(error.localizedDescription)"])
        }
        let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber])
        await MainActor.run {
            if latest == self.generation { analyzerFormat = format }
        }
    }

    // Listening without fn held: one fn tap finishes, Esc cancels.
    var isHandsFree: Bool { handsFree && phase == .listening }

    // Esc from the shortcut tap; true when it cancelled a hands-free dictation.
    func cancelHandsFree() -> Bool {
        guard isHandsFree else { return false }
        stop(cancel: true)
        return true
    }

    func start(handsFree: Bool = false) {
        guard phase == .idle else { return }
        guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else {
            Permissions.askOnce("mic")
            emit("error", ["message": "Allow Bitties under Microphone in Privacy & Security."])
            return
        }

        let transcriber = makeTranscriber()
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let (stream, input) = AsyncStream<AnalyzerInput>.makeStream()
        let node = engine.inputNode
        let micFormat = node.outputFormat(forBus: 0)
        let targetFormat = analyzerFormat ?? micFormat
        let converter = micFormat == targetFormat ? nil : AVAudioConverter(from: micFormat, to: targetFormat)

        peakLock.withLock { peak = 0 }
        // Audio is queued in the stream while the analyzer spins up, so the first words aren't lost.
        node.installTap(onBus: 0, bufferSize: 4096, format: micFormat) { [weak self] buffer, _ in
            self?.track(buffer)
            if let converted = convert(buffer, with: converter, to: targetFormat) {
                input.yield(AnalyzerInput(buffer: converted))
            }
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            node.removeTap(onBus: 0)
            input.finish()
            emit("error", ["message": "Couldn't use the microphone: \(error.localizedDescription)"])
            return
        }

        session += 1
        phase = .listening
        self.handsFree = handsFree
        self.input = input
        self.analyzer = analyzer
        Sfx.shared.play(.listen)
        // Mute once the start chirp has played, unless dictation already ended.
        let started = session
        DispatchQueue.main.asyncAfter(deadline: .now() + Sound.listen.duration) { [weak self] in
            guard let self, self.phase == .listening, self.session == started else { return }
            self.muteSystemAudio()
        }

        let collector = Task { () throws -> String in
            var text = ""
            for try await result in transcriber.results where result.isFinal {
                text += String(result.text.characters)
            }
            return text
        }
        pipeline = Task {
            try await analyzer.start(inputSequence: stream)
            try await analyzer.finalizeAndFinishThroughEndOfInput()
            return try await collector.value
        }
        overlay.show(locked: handsFree)
        emit("listening", handsFree ? ["text": "hands-free"] : [:])
        if handsFree {
            DispatchQueue.main.asyncAfter(deadline: .now() + handsFreeLimit) { [weak self] in
                guard let self, self.isHandsFree, self.session == started else { return }
                self.stop(cancel: false)
            }
        }
    }

    func stop(cancel: Bool, quietly: Bool = false) {
        guard phase == .listening else { return }
        handsFree = false
        engine.stop()
        engine.inputNode.removeTap(onBus: 0)
        restoreSystemAudio()
        if !quietly { Sfx.shared.play(cancel ? .soft : .stop) }
        input?.finish()
        input = nil

        if cancel {
            phase = .idle
            pipeline?.cancel()
            pipeline = nil
            if let analyzer {
                Task { await analyzer.cancelAndFinishNow() }
            }
            analyzer = nil
            overlay.hide()
            emit("cancelled")
            return
        }

        phase = .finishing
        overlay.showWorking()
        emit("transcribing")
        let current = session
        let pipeline = self.pipeline
        Task {
            do {
                let text = try await pipeline?.value ?? ""
                DispatchQueue.main.async { self.finish(text: text, error: nil, session: current) }
            } catch {
                DispatchQueue.main.async { self.finish(text: "", error: error, session: current) }
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + finalResultTimeout) { [weak self] in
            self?.finish(text: "", error: nil, session: current, timedOut: true)
        }
    }

    func shutdown() {
        stop(cancel: true, quietly: true)
        restoreSystemAudio()
    }

    private func makeTranscriber(_ locale: Locale? = nil) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale ?? self.locale, preset: .transcription)
    }

    private func finish(text: String, error: Error?, session current: Int, timedOut: Bool = false) {
        guard current == session, phase == .finishing else { return }
        pipeline = nil
        if timedOut, let analyzer {
            Task { await analyzer.cancelAndFinishNow() }
        }
        analyzer = nil

        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else {
            phase = .idle
            overlay.hide()
            Sfx.shared.play(.soft)
            emit("empty", ["message": emptyReason(error: error, timedOut: timedOut)])
            return
        }
        // The overlay keeps its "working" look while tidy-up runs; a new dictation waits for it.
        phase = .tidying
        Tidy.run(text) { [weak self] final in
            guard let self else { return }
            self.phase = .idle
            self.overlay.hide()
            if AgentNote.attach(final) {
                copiedOverlay.show(text: "Shot + note copied")
                emit("shot-note", ["text": final])
                return
            }
            Sfx.shared.play(.done)
            writePasteboard { $0.setString(final, forType: .string) }
            emit("done", ["text": final, "pasted": pasteIntoFrontApp() ? "true" : "false"])
        }
    }

    private func track(_ buffer: AVAudioPCMBuffer) {
        guard let samples = buffer.floatChannelData?[0] else { return }
        var loudest: Float = 0
        for index in 0..<Int(buffer.frameLength) {
            loudest = max(loudest, abs(samples[index]))
        }
        peakLock.withLock { peak = max(peak, loudest) }
        meter.push(samples: samples, count: Int(buffer.frameLength))
    }

    private func emptyReason(error: Error?, timedOut: Bool) -> String {
        if peakLock.withLock({ peak }) < 0.0001 {
            return "No sound. Check Microphone access and your input device."
        }
        if let error = error as NSError? {
            return "Speech recognition failed: \(error.localizedDescription) (\(error.domain) \(error.code))"
        }
        if timedOut {
            return "Speech recognition took too long. Try again."
        }
        return "Didn't catch anything. Hold fn and try again."
    }

    private func muteSystemAudio() {
        let alreadyMuted = runAppleScript("output muted of (get volume settings)")?.booleanValue ?? true
        if !alreadyMuted {
            _ = runAppleScript("set volume output muted true")
            mutedByUs = true
        }
    }

    private func restoreSystemAudio() {
        guard mutedByUs else { return }
        mutedByUs = false
        _ = runAppleScript("set volume output muted false")
    }

    private func runAppleScript(_ source: String) -> NSAppleEventDescriptor? {
        var error: NSDictionary?
        return NSAppleScript(source: source)?.executeAndReturnError(&error)
    }
}

// Resamples mic audio into the format the speech model wants.
func convert(_ buffer: AVAudioPCMBuffer, with converter: AVAudioConverter?, to format: AVAudioFormat) -> AVAudioPCMBuffer? {
    guard let converter else { return buffer }
    let ratio = format.sampleRate / buffer.format.sampleRate
    let capacity = AVAudioFrameCount((Double(buffer.frameLength) * ratio).rounded(.up)) + 1
    guard let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { return nil }
    var consumed = false
    var error: NSError?
    converter.convert(to: output, error: &error) { _, status in
        if consumed {
            status.pointee = .noDataNow
            return nil
        }
        consumed = true
        status.pointee = .haveData
        return buffer
    }
    return error == nil ? output : nil
}

// Loudness of the latest mic audio, 0...1, written on the audio thread and read by the overlay.
final class LevelMeter: @unchecked Sendable {
    private let lock = NSLock()
    private var level: Float = 0

    func push(samples: UnsafePointer<Float>, count: Int) {
        guard count > 0 else { return }
        var sum: Float = 0
        for index in 0..<count {
            sum += samples[index] * samples[index]
        }
        let decibels = 20 * log10(max(sqrt(sum / Float(count)), 1e-6))
        // -55 dB (room hush) maps to 0, -15 dB (close speech) to 1.
        let normalized = min(max((decibels + 55) / 40, 0), 1)
        lock.withLock { level = normalized }
    }

    // The latest buffer's level; held between buffers (~12 a second) so the 60 fps bars don't pump.
    func current() -> CGFloat {
        lock.withLock { CGFloat(level) }
    }

    func reset() {
        lock.withLock { level = 0 }
    }
}

// Tiny Snap and Hum, drawn from the same 40×40 shapes as the app's dock bitties.
enum Bitty {
    // Maps the 40-unit, y-down artwork onto `rect` in AppKit's y-up view space.
    private static func artwork(in rect: NSRect, _ draw: () -> Void) {
        NSGraphicsContext.saveGraphicsState()
        let transform = NSAffineTransform()
        transform.translateX(by: rect.minX, yBy: rect.maxY)
        transform.scaleX(by: rect.width / 40, yBy: -rect.height / 40)
        transform.concat()
        draw()
        NSGraphicsContext.restoreGraphicsState()
    }

    private static func eye(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) {
        NSBezierPath(ovalIn: NSRect(x: x - r, y: y - r, width: r * 2, height: r * 2)).fill()
    }

    // A happy closed eye: a little downward curve.
    private static func closedEye(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) {
        let w = r + 0.4
        let lid = NSBezierPath()
        lid.move(to: NSPoint(x: x - w, y: y - 0.4))
        lid.curve(to: NSPoint(x: x + w, y: y - 0.4), controlPoint1: NSPoint(x: x - w / 2, y: y + w * 0.9), controlPoint2: NSPoint(x: x + w / 2, y: y + w * 0.9))
        lid.lineWidth = 2.6
        lid.lineCapStyle = .round
        lid.stroke()
    }

    static func snap(in rect: NSRect, winking: Bool) {
        artwork(in: rect) {
            Pill.accent.setFill()
            NSBezierPath(roundedRect: NSRect(x: 15, y: 5, width: 10, height: 7), xRadius: 2, yRadius: 2).fill()
            NSBezierPath(roundedRect: NSRect(x: 6, y: 10, width: 28, height: 24), xRadius: 7, yRadius: 7).fill()
            // At pill size the viewfinder marks drown out the face, so mini Snap is just eyes.
            Pill.paper.set()
            eye(15, 22, 3.2)
            if winking { closedEye(25, 22, 3.2) } else { eye(25, 22, 3.2) }
        }
    }

    // `mouth` 0...1 opens Hum's mouth with the voice; `thinking` looks up while the text is worked out.
    static func hum(in rect: NSRect, mouth: CGFloat, thinking: Bool) {
        artwork(in: rect) {
            Pill.accent.set()
            let stand = NSBezierPath()
            stand.move(to: NSPoint(x: 8, y: 19))
            stand.curve(to: NSPoint(x: 32, y: 19), controlPoint1: NSPoint(x: 8, y: 35), controlPoint2: NSPoint(x: 32, y: 35))
            stand.move(to: NSPoint(x: 20, y: 31))
            stand.line(to: NSPoint(x: 20, y: 35))
            stand.move(to: NSPoint(x: 14, y: 36.5))
            stand.line(to: NSPoint(x: 26, y: 36.5))
            stand.lineWidth = 3
            stand.lineCapStyle = .round
            stand.stroke()
            NSBezierPath(roundedRect: NSRect(x: 12, y: 3, width: 16, height: 25), xRadius: 8, yRadius: 8).fill()
            Pill.paper.set()
            let lookUp: CGFloat = thinking ? -2 : 0
            eye(16.5, 13.5 + lookUp, 2)
            eye(23.5, 13.5 + lookUp, 2)
            let open = thinking ? 0 : min(1, mouth)
            if open > 0.05 {
                let height = 5.2 * open
                NSBezierPath(ovalIn: NSRect(x: 17, y: 21 - height / 2, width: 6, height: height)).fill()
            }
        }
    }
}

// Soft little chirps, synthesized once and cached; quiet, short and skipped when macOS UI sounds are off.
struct Note {
    var from: Double
    var to: Double
    var start: Double
    var length: Double
    var gain: Double
    // A bright "tok" at the start, like a tiny mallet.
    var mallet = false
    // A little wobble, for the sad "aww".
    var wobble = false
}

enum Sound: CaseIterable {
    case listen, stop, done, soft, open, copied

    fileprivate var notes: [Note] {
        switch self {
        // Bubbly "bloop-pip!": a quick rise, then a tiny high hop.
        case .listen: return [
            Note(from: 480, to: 1150, start: 0, length: 0.075, gain: 0.75, mallet: true),
            Note(from: 1500, to: 1580, start: 0.085, length: 0.06, gain: 0.5, mallet: true),
        ]
        // "pip-pop": two mallet taps stepping down, like "got it".
        case .stop: return [
            Note(from: 1320, to: 1320, start: 0, length: 0.05, gain: 0.55, mallet: true),
            Note(from: 990, to: 960, start: 0.06, length: 0.08, gain: 0.6, mallet: true),
        ]
        // Happy double bubble once the text lands.
        case .done: return [
            Note(from: 620, to: 1250, start: 0, length: 0.05, gain: 0.6),
            Note(from: 820, to: 1650, start: 0.06, length: 0.06, gain: 0.55),
        ]
        // Little "aww", sliding down with a wobble.
        case .soft: return [Note(from: 760, to: 500, start: 0, length: 0.18, gain: 0.45, wobble: true)]
        case .open: return [Note(from: 1400, to: 1300, start: 0, length: 0.035, gain: 0.6)]
        case .copied: return [
            Note(from: 1046, to: 1046, start: 0, length: 0.06, gain: 0.6),
            Note(from: 1318, to: 1318, start: 0.05, length: 0.06, gain: 0.6),
            Note(from: 1568, to: 1568, start: 0.1, length: 0.14, gain: 0.7),
        ]
        }
    }

    var duration: TimeInterval { notes.map { $0.start + $0.length }.max() ?? 0 }
}

final class Sfx {
    static let shared = Sfx()
    private static let volume: Float = 0.3
    private var cache: [Sound: NSSound] = [:]

    func play(_ sound: Sound) {
        let enabled = UserDefaults.standard.object(forKey: "com.apple.sound.uiaudio.enabled") as? Bool ?? true
        guard enabled else { return }
        let player = cache[sound] ?? NSSound(data: Self.wav(sound))
        guard let player else { return }
        cache[sound] = player
        player.volume = Self.volume
        player.stop()
        player.play()
    }

    private static func wav(_ sound: Sound) -> Data {
        let rate = 44_100.0
        let count = Int(sound.duration * rate) + 1
        var samples = [Double](repeating: 0, count: count)
        for note in sound.notes {
            let begin = Int(note.start * rate)
            var phase = 0.0
            for index in 0..<Int(note.length * rate) where begin + index < count {
                let t = Double(index) / rate
                let progress = t / note.length
                let wobble = note.wobble ? 1 + 0.035 * sin(2 * .pi * 11 * t) : 1
                phase += 2 * .pi * note.from * pow(note.to / note.from, progress) * wobble / rate
                // Quick attack, gentle decay and a short release so nothing clicks.
                let envelope = min(1, t / 0.004) * exp(-progress * 4) * min(1, (note.length - t) / 0.006)
                var tone = sin(phase) * 0.85 + sin(2 * phase) * 0.15
                if note.mallet { tone += sin(4 * phase) * 0.3 * exp(-t / 0.012) }
                samples[begin + index] += tone * envelope * note.gain
            }
        }
        var data = Data()
        func append<T: FixedWidthInteger>(_ value: T) { withUnsafeBytes(of: value.littleEndian) { data.append(contentsOf: $0) } }
        data.append(contentsOf: Array("RIFF".utf8)); append(UInt32(36 + count * 2))
        data.append(contentsOf: Array("WAVEfmt ".utf8)); append(UInt32(16)); append(UInt16(1)); append(UInt16(1))
        append(UInt32(rate)); append(UInt32(rate * 2)); append(UInt16(2)); append(UInt16(16))
        data.append(contentsOf: Array("data".utf8)); append(UInt32(count * 2))
        for sample in samples { append(Int16(max(-1, min(1, sample * 0.5)) * 32_767)) }
        return data
    }
}

// The Sleepy dock palette (oat, ink, tomato) for the little pills that follow the cursor.
enum Pill {
    static let top = NSColor(srgbRed: 1.0, green: 0.985, blue: 0.958, alpha: 1)
    static let bottom = NSColor(srgbRed: 0.938, green: 0.904, blue: 0.859, alpha: 1)
    static let border = NSColor(srgbRed: 0.778, green: 0.736, blue: 0.691, alpha: 1)
    static let ink = NSColor(srgbRed: 0.166, green: 0.108, blue: 0.068, alpha: 1)
    static let accent = NSColor(srgbRed: 0.74, green: 0.238, blue: 0.108, alpha: 1)
    static let paper = NSColor(srgbRed: 0.968, green: 0.945, blue: 0.908, alpha: 1)
    static let height: CGFloat = 30
    static let cursorGap: CGFloat = 14

    static func makePanel(size: NSSize) -> NSPanel {
        let panel = NSPanel(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: true
        )
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.level = .popUpMenu
        panel.ignoresMouseEvents = true
        panel.hidesOnDeactivate = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        return panel
    }

    // Under and to the right of the cursor, flipped to stay on screen near the edges.
    static func origin(for size: NSSize) -> NSPoint {
        let mouse = NSEvent.mouseLocation
        let screen = NSScreen.screens.first { NSMouseInRect(mouse, $0.frame, false) } ?? NSScreen.main
        let bounds = screen?.visibleFrame ?? .infinite
        // AppKit's y axis points up, so "below the cursor" means subtracting.
        var origin = NSPoint(x: mouse.x + cursorGap, y: mouse.y - cursorGap - size.height)
        if origin.x + size.width > bounds.maxX {
            origin.x = mouse.x - cursorGap - size.width
        }
        if origin.y < bounds.minY {
            origin.y = mouse.y + cursorGap
        }
        return origin
    }

    // Oat body, a gloss over the top half and a warm hairline: a tiny piece of the Bitties window.
    static func drawBody(in bounds: NSRect) {
        let rect = bounds.insetBy(dx: 0.5, dy: 0.5)
        let radius = rect.height / 2
        let body = NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius)
        NSGradient(starting: top, ending: bottom)?.draw(in: body, angle: -90)
        NSGraphicsContext.saveGraphicsState()
        body.addClip()
        let gloss = NSRect(x: rect.minX, y: rect.midY, width: rect.width, height: rect.height / 2)
        NSGradient(starting: NSColor.white.withAlphaComponent(0), ending: NSColor.white.withAlphaComponent(0.7))?
            .draw(in: gloss, angle: 90)
        NSGraphicsContext.restoreGraphicsState()
        border.setStroke()
        body.lineWidth = 1
        body.stroke()
    }
}

// Hum with live tomato bars while listening, a soft pulse while transcribing.
final class WaveOverlay {
    private static let size = NSSize(width: 86, height: Pill.height)
    // Hands-free adds a little lock at the end.
    private static let lockedSize = NSSize(width: 102, height: Pill.height)
    private var size = WaveOverlay.size

    private let meter: LevelMeter
    private let panel: NSPanel
    private let wave: WaveView
    private var timer: Timer?

    init(meter: LevelMeter) {
        self.meter = meter
        panel = Pill.makePanel(size: Self.size)
        wave = WaveView(frame: NSRect(origin: .zero, size: Self.size))
        panel.contentView = wave
    }

    func show(locked: Bool = false) {
        meter.reset()
        wave.reset()
        wave.working = false
        wave.locked = locked
        size = locked ? Self.lockedSize : Self.size
        panel.setContentSize(size)
        wave.frame = NSRect(origin: .zero, size: size)
        panel.setFrameOrigin(Pill.origin(for: size))
        panel.orderFrontRegardless()
        guard timer == nil else { return }
        let timer = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in self?.tick() }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    func showWorking() {
        wave.working = true
    }

    func hide() {
        timer?.invalidate()
        timer = nil
        panel.orderOut(nil)
    }

    private func tick() {
        panel.setFrameOrigin(Pill.origin(for: size))
        wave.update(level: wave.working ? 0 : meter.current())
        wave.needsDisplay = true
    }
}

final class WaveView: NSView {
    private static let barCount = 9
    private static let barWidth: CGFloat = 3
    private static let barGap: CGFloat = 2
    private static let iconSize: CGFloat = 22

    // Bars stay put: tallest in the middle, each swaying slowly at its own pace so speech looks alive.
    private static let shape: [CGFloat] = [0.35, 0.55, 0.75, 0.9, 1, 0.9, 0.75, 0.55, 0.35]
    private static let sway: [(speed: Double, offset: Double)] = [
        (2.1, 0.0), (2.9, 1.7), (2.4, 3.1), (3.3, 0.9), (2.7, 2.4), (3.1, 4.2), (2.3, 1.2), (2.8, 3.6), (2.0, 5.0),
    ]

    var working = false
    var locked = false
    private var level: CGFloat = 0
    private let reduceMotion = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion

    func reset() {
        level = 0
    }

    // Eases toward the voice, a little quicker up than down, so bars glide instead of jumping.
    func update(level target: CGFloat) {
        level += (target - level) * (target > level ? 0.3 : 0.1)
    }

    override func draw(_ dirtyRect: NSRect) {
        Pill.drawBody(in: bounds)
        let icon = NSRect(x: 8, y: (bounds.height - Self.iconSize) / 2, width: Self.iconSize, height: Self.iconSize)
        Bitty.hum(in: icon, mouth: level * 1.4, thinking: working)

        let count = Self.barCount
        let maxHeight = bounds.height - 12
        let minHeight: CGFloat = 3
        var x = icon.maxX + 5
        let time = Date.timeIntervalSinceReferenceDate

        // A gentle pulse in place while the text is being worked out.
        let pulse = reduceMotion ? 0.5 : CGFloat(sin(time * 3) + 1) / 2
        for index in 0..<count {
            let height: CGFloat
            var alpha: CGFloat = 1
            if working {
                height = minHeight + maxHeight * 0.3 * Self.shape[index] * pulse
                alpha = 0.45 + 0.55 * pulse
            } else {
                let (speed, offset) = Self.sway[index]
                let swing = reduceMotion ? 1 : 0.65 + 0.35 * CGFloat(sin(time * speed + offset))
                height = minHeight + (maxHeight - minHeight) * level * Self.shape[index] * swing
            }
            let bar = NSRect(x: x, y: (bounds.height - height) / 2, width: Self.barWidth, height: height)
            Pill.accent.withAlphaComponent(alpha).setFill()
            NSBezierPath(roundedRect: bar, xRadius: Self.barWidth / 2, yRadius: Self.barWidth / 2).fill()
            x += Self.barWidth + Self.barGap
        }
        if locked { drawLock(atX: x + 3) }
    }

    // A small padlock: hands-free, so fn can be let go.
    private func drawLock(atX x: CGFloat) {
        let body = NSRect(x: x, y: bounds.midY - 5, width: 9, height: 7)
        Pill.ink.withAlphaComponent(0.75).set()
        NSBezierPath(roundedRect: body, xRadius: 1.5, yRadius: 1.5).fill()
        let shackle = NSBezierPath()
        shackle.lineWidth = 1.5
        shackle.move(to: NSPoint(x: body.minX + 2, y: body.maxY))
        shackle.line(to: NSPoint(x: body.minX + 2, y: body.maxY + 2))
        shackle.appendArc(withCenter: NSPoint(x: body.midX, y: body.maxY + 2), radius: 2.5, startAngle: 180, endAngle: 0, clockwise: true)
        shackle.line(to: NSPoint(x: body.maxX - 2, y: body.maxY))
        shackle.stroke()
    }
}

// "snap! it's on your clipboard": fades in by the cursor after a screenshot, follows it, then fades away.
final class CopiedOverlay {
    private static let fadeIn: TimeInterval = 0.16
    private static let visibleFor: TimeInterval = 1.4
    private static let fadeOut: TimeInterval = 0.24
    private lazy var view = CopiedView()
    private lazy var panel: NSPanel = {
        let panel = Pill.makePanel(size: view.frame.size)
        panel.contentView = view
        return panel
    }()
    private var shown = 0
    private var shownAt = Date()
    private var timer: Timer?

    func show(text: String = CopiedView.defaultText) {
        shown += 1
        let current = shown
        shownAt = Date()
        view.winking = false
        view.text = text
        panel.setContentSize(view.frame.size)
        panel.setFrameOrigin(Pill.origin(for: panel.frame.size))
        panel.alphaValue = 0
        panel.orderFrontRegardless()
        Sfx.shared.play(.copied)
        NSAnimationContext.runAnimationGroup { context in
            context.duration = Self.fadeIn
            panel.animator().alphaValue = 1
        }
        if timer == nil {
            let timer = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in self?.tick() }
            RunLoop.main.add(timer, forMode: .common)
            self.timer = timer
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.fadeIn + Self.visibleFor) { [weak self] in
            guard let self, self.shown == current else { return }
            NSAnimationContext.runAnimationGroup({ context in
                context.duration = Self.fadeOut
                self.panel.animator().alphaValue = 0
            }, completionHandler: {
                // A newer screenshot may have started showing the pill again meanwhile.
                guard self.shown == current else { return }
                self.timer?.invalidate()
                self.timer = nil
                self.panel.orderOut(nil)
            })
        }
    }

    private func tick() {
        panel.setFrameOrigin(Pill.origin(for: panel.frame.size))
        // Snap winks once, a beat after popping in.
        let age = Date().timeIntervalSince(shownAt)
        let winking = age > 0.35 && age < 0.65
        if winking != view.winking {
            view.winking = winking
            view.needsDisplay = true
        }
    }
}

final class CopiedView: NSView {
    static let defaultText = "snap! it's on your clipboard"
    private static let iconSize: CGFloat = 22
    private let attributes: [NSAttributedString.Key: Any]
    var winking = false
    var text = CopiedView.defaultText {
        didSet { setFrameSize(Self.size(of: text, attributes)) }
    }

    init() {
        let base = NSFont.systemFont(ofSize: 13, weight: .semibold)
        let font = base.fontDescriptor.withDesign(.rounded).flatMap { NSFont(descriptor: $0, size: 13) } ?? base
        attributes = [.font: font, .foregroundColor: Pill.ink]
        super.init(frame: NSRect(origin: .zero, size: Self.size(of: Self.defaultText, attributes)))
    }

    private static func size(of text: String, _ attributes: [NSAttributedString.Key: Any]) -> NSSize {
        let textWidth = ceil((text as NSString).size(withAttributes: attributes).width)
        return NSSize(width: 6 + iconSize + 6 + textWidth + 14, height: Pill.height)
    }

    required init?(coder: NSCoder) { nil }

    override func draw(_ dirtyRect: NSRect) {
        Pill.drawBody(in: bounds)
        let icon = NSRect(x: 6, y: (bounds.height - Self.iconSize) / 2, width: Self.iconSize, height: Self.iconSize)
        Bitty.snap(in: icon, winking: winking)
        let text = self.text as NSString
        let size = text.size(withAttributes: attributes)
        text.draw(at: NSPoint(x: icon.maxX + 6, y: (bounds.height - size.height) / 2), withAttributes: attributes)
    }
}

// What was just captured, worked out from the drag (area) or click (window) seen during the capture.
struct Shot {
    let rect: NSRect
    let image: CGImage
    // Areas get an oat photo card; window shots already carry macOS's own shadow and corners.
    let card: Bool
}

final class CaptureTracker {
    private var armed = false
    private var down: CGPoint?
    private var up: CGPoint?

    func start() {
        armed = true
        down = nil
        up = nil
    }

    func record(_ type: CGEventType, at location: CGPoint) {
        guard armed else { return }
        if type == .leftMouseDown {
            down = location
        } else if type == .leftMouseUp {
            up = location
        }
    }

    func finish() -> Shot? {
        defer { armed = false }
        guard armed, let down, let up,
              let data = NSPasteboard.general.data(forType: .png),
              let bitmap = NSBitmapImageRep(data: data),
              let image = bitmap.cgImage else { return nil }
        let start = Self.appKit(down)
        let end = Self.appKit(up)
        let screen = NSScreen.screens.first { NSMouseInRect(end, $0.frame, false) } ?? NSScreen.main
        let scale = screen?.backingScaleFactor ?? 2
        let size = NSSize(width: CGFloat(bitmap.pixelsWide) / scale, height: CGFloat(bitmap.pixelsHigh) / scale)
        if hypot(end.x - start.x, end.y - start.y) >= 4 {
            // Anchor at the release corner, so a selection moved with Space still lines up.
            let x = end.x >= start.x ? end.x - size.width : end.x
            let y = end.y >= start.y ? end.y - size.height : end.y
            return Shot(rect: NSRect(origin: NSPoint(x: x, y: y), size: size), image: image, card: true)
        }
        let center = Self.windowBounds(at: up).map { Self.appKit(CGPoint(x: $0.midX, y: $0.midY)) } ?? end
        let rect = NSRect(x: center.x - size.width / 2, y: center.y - size.height / 2, width: size.width, height: size.height)
        return Shot(rect: rect, image: image, card: false)
    }

    // Event and window-list points start at the top-left of the main screen; AppKit's start at its bottom-left.
    private static func appKit(_ point: CGPoint) -> NSPoint {
        NSPoint(x: point.x, y: (NSScreen.screens.first?.frame.maxY ?? 0) - point.y)
    }

    private static func windowBounds(at point: CGPoint) -> CGRect? {
        let own = ProcessInfo.processInfo.processIdentifier
        let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
        guard let windows = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else { return nil }
        for info in windows {
            guard (info[kCGWindowLayer as String] as? Int) == 0,
                  (info[kCGWindowOwnerPID as String] as? Int32) != own,
                  let dict = info[kCGWindowBounds as String] as? NSDictionary,
                  let bounds = CGRect(dictionaryRepresentation: dict as CFDictionary),
                  bounds.contains(point) else { continue }
            return bounds
        }
        return nil
    }
}

// Scoop: the shot lifts like a little photo, tilts, then gets scooped into the cursor where the pill appears.
final class ScoopOverlay {
    static let pillDelay: TimeInterval = 0.6
    private static let duration: CFTimeInterval = 0.7
    private static let margin: CGFloat = 48
    private var panel: NSPanel?
    private var played = 0

    // False when there's nothing to animate, so the pill can show straight away.
    func play(_ shot: Shot) -> Bool {
        guard !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion,
              shot.rect.width >= 8, shot.rect.height >= 8 else { return false }
        played += 1
        let current = played
        let frame = shot.rect.insetBy(dx: -Self.margin, dy: -Self.margin)
        let panel = self.panel ?? Pill.makePanel(size: frame.size)
        self.panel = panel
        panel.hasShadow = false
        panel.setFrame(frame, display: false)
        let view = NSView(frame: NSRect(origin: .zero, size: frame.size))
        view.wantsLayer = true
        panel.contentView = view

        let photo = Self.photoLayer(for: shot)
        let mouse = NSEvent.mouseLocation
        let tip = NSPoint(x: min(max(mouse.x, shot.rect.minX), shot.rect.maxX), y: min(max(mouse.y, shot.rect.minY), shot.rect.maxY))
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        photo.bounds = NSRect(origin: .zero, size: shot.rect.size)
        photo.anchorPoint = CGPoint(x: (tip.x - shot.rect.minX) / shot.rect.width, y: (tip.y - shot.rect.minY) / shot.rect.height)
        photo.position = CGPoint(x: tip.x - frame.minX, y: tip.y - frame.minY)
        photo.opacity = 0
        view.layer?.addSublayer(photo)
        photo.add(Self.animation(), forKey: "scoop")
        CATransaction.commit()
        panel.orderFrontRegardless()

        DispatchQueue.main.asyncAfter(deadline: .now() + Self.duration + 0.05) { [weak self] in
            guard let self, self.played == current else { return }
            self.panel?.orderOut(nil)
            self.panel?.contentView = nil
        }
        return true
    }

    private static func photoLayer(for shot: Shot) -> CALayer {
        let photo = CALayer()
        guard shot.card else {
            photo.contents = shot.image
            photo.contentsGravity = .resize
            return photo
        }
        let border: CGFloat = 3
        photo.backgroundColor = Pill.paper.cgColor
        photo.cornerRadius = 4
        photo.borderColor = Pill.border.cgColor
        photo.borderWidth = 0.5
        photo.shadowColor = Pill.ink.cgColor
        photo.shadowOpacity = 0.35
        photo.shadowRadius = 14
        photo.shadowOffset = CGSize(width: 0, height: -12)
        let picture = CALayer()
        picture.frame = NSRect(origin: .zero, size: shot.rect.size).insetBy(dx: border, dy: border)
        picture.contents = shot.image
        picture.contentsGravity = .resize
        picture.cornerRadius = 1.5
        picture.masksToBounds = true
        photo.addSublayer(picture)
        return photo
    }

    // Matches the mockup: pop in tilted, hold a beat, then shrink and spin into the cursor tip.
    private static func animation() -> CAAnimationGroup {
        let degree = CGFloat.pi / 180
        let rest = CATransform3DIdentity
        let lifted = CATransform3DRotate(CATransform3DMakeScale(1.03, 1.03, 1), 1.5 * degree, 0, 0, 1)
        let scooped = CATransform3DRotate(CATransform3DMakeScale(0.06, 0.06, 1), -6 * degree, 0, 0, 1)
        let ease = CAMediaTimingFunction(controlPoints: 0.2, 0, 0, 1)
        let keyTimes: [NSNumber] = [0, 0.15, 0.4, 1]

        let transform = CAKeyframeAnimation(keyPath: "transform")
        transform.values = [rest, lifted, lifted, scooped].map { NSValue(caTransform3D: $0) }
        transform.keyTimes = keyTimes
        transform.timingFunctions = [ease, ease, ease]
        let opacity = CAKeyframeAnimation(keyPath: "opacity")
        opacity.values = [0, 1, 1, 0]
        opacity.keyTimes = keyTimes
        opacity.timingFunctions = [ease, ease, ease]

        let group = CAAnimationGroup()
        group.animations = [transform, opacity]
        group.duration = duration
        return group
    }
}

final class FunctionKeyWatcher {
    private let dictation: Dictation
    private var tap: CFMachPort?
    private var held = false
    private var otherKeyPressed = false
    private var press = 0
    private var pressedAt = Date()
    private var lastTap: Date?
    // The fn release after a hands-free start or finish isn't a dictation release.
    private var ignoreRelease = false
    // Only ⇧, ⌘, ⌥, 2, 4, 5 and fn are reported, so the page can press its keycaps; nothing else is tracked.
    private var twoDown = false
    private var fourDown = false
    private var fiveDown = false
    private var keysDown: [String] = []

    init(dictation: Dictation) {
        self.dictation = dictation
    }

    // Retries until Input Monitoring is granted, so the user doesn't have to restart Bitties.
    func installWhenAllowed() {
        if install() {
            emit("ready")
            return
        }
        emit("error", ["message": "Allow Bitties under Input Monitoring to use fn."])
        Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] timer in
            guard let self, self.install() else { return }
            timer.invalidate()
            emit("ready")
        }
    }

    private func install() -> Bool {
        let mask = CGEventMask(1 << CGEventType.flagsChanged.rawValue)
            | CGEventMask(1 << CGEventType.keyDown.rawValue)
            | CGEventMask(1 << CGEventType.keyUp.rawValue)
            | CGEventMask(1 << CGEventType.leftMouseDown.rawValue)
            | CGEventMask(1 << CGEventType.leftMouseUp.rawValue)
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .listenOnly,
            eventsOfInterest: mask,
            callback: { _, type, event, info in
                if let info {
                    Unmanaged<FunctionKeyWatcher>.fromOpaque(info).takeUnretainedValue().handle(type: type, event: event)
                }
                return Unmanaged.passUnretained(event)
            },
            userInfo: Unmanaged.passUnretained(self).toOpaque()
        ) else { return false }
        self.tap = tap
        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        return true
    }

    // ⇧⌘4 or ⇧⌘5. Electrobun's global shortcut misses them in some apps, but this tap sees every key.
    private func isShortcut(_ event: CGEvent, keyCode: Int64) -> Bool {
        let modifiers = event.flags.intersection([.maskCommand, .maskShift, .maskControl, .maskAlternate])
        return event.getIntegerValueField(.keyboardEventKeycode) == keyCode
            && modifiers == [.maskCommand, .maskShift]
            && event.getIntegerValueField(.keyboardEventAutorepeat) == 0
    }

    private func reportKeys(_ flags: CGEventFlags) {
        var keys: [String] = []
        if flags.contains(.maskShift) { keys.append("shift") }
        if flags.contains(.maskCommand) { keys.append("cmd") }
        if flags.contains(.maskAlternate) { keys.append("alt") }
        if twoDown { keys.append("2") }
        if fourDown { keys.append("4") }
        if fiveDown { keys.append("5") }
        if held { keys.append("fn") }
        guard keys != keysDown else { return }
        keysDown = keys
        emit("keys", ["text": keys.joined(separator: " ")])
    }

    private func handle(type: CGEventType, event: CGEvent) {
        if type == .leftMouseDown || type == .leftMouseUp {
            captureTracker.record(type, at: event.location)
            return
        }
        handleDictation(type: type, event: event)
        trackKeycaps(type: type, event: event)
    }

    // Also called by ShortcutTap for keys it swallows, which this tap may never see.
    func trackKeycaps(type: CGEventType, event: CGEvent) {
        let keyCode = event.getIntegerValueField(.keyboardEventKeycode)
        if type == .keyDown && keyCode == twoKeyCode { twoDown = true }
        if type == .keyUp && keyCode == twoKeyCode { twoDown = false }
        if type == .keyDown && keyCode == fourKeyCode { fourDown = true }
        if type == .keyUp && keyCode == fourKeyCode { fourDown = false }
        if type == .keyDown && keyCode == fiveKeyCode { fiveDown = true }
        if type == .keyUp && keyCode == fiveKeyCode { fiveDown = false }
        if type == .keyDown || type == .keyUp || type == .flagsChanged { reportKeys(event.flags) }
    }

    private func handleDictation(type: CGEventType, event: CGEvent) {
        switch type {
        case .tapDisabledByTimeout, .tapDisabledByUserInput:
            if let tap { CGEvent.tapEnable(tap: tap, enable: true) }
        case .keyDown:
            // Typing during hands-free dictation is fine; only a held fn is cancelled by other keys.
            if held && !ignoreRelease {
                otherKeyPressed = true
                dictation.stop(cancel: true)
            } else if isShortcut(event, keyCode: fourKeyCode) {
                emit("screenshot-shortcut")
            } else if isShortcut(event, keyCode: fiveKeyCode) {
                emit("window-shortcut")
            }
        case .flagsChanged:
            guard event.getIntegerValueField(.keyboardEventKeycode) == functionKeyCode else {
                if held { otherKeyPressed = true }
                return
            }
            let down = event.flags.contains(.maskSecondaryFn)
            let otherModifiers: CGEventFlags = [.maskCommand, .maskShift, .maskControl, .maskAlternate]
            if down && !held {
                held = true
                let clean = event.flags.intersection(otherModifiers).isEmpty
                if dictation.isHandsFree {
                    ignoreRelease = true
                    dictation.stop(cancel: false)
                    return
                }
                if clean, let tap = lastTap, Date().timeIntervalSince(tap) <= doubleTapWindow {
                    lastTap = nil
                    ignoreRelease = true
                    dictation.start(handsFree: true)
                    return
                }
                lastTap = nil
                otherKeyPressed = !clean
                pressedAt = Date()
                press += 1
                let current = press
                DispatchQueue.main.asyncAfter(deadline: .now() + holdDelay) { [weak self] in
                    guard let self, self.held, self.press == current, !self.otherKeyPressed else { return }
                    self.dictation.start()
                }
            } else if !down && held {
                held = false
                if ignoreRelease {
                    ignoreRelease = false
                    return
                }
                // A quick, clean tap may be the first half of a double tap.
                lastTap = !otherKeyPressed && Date().timeIntervalSince(pressedAt) < holdDelay ? Date() : nil
                dictation.stop(cancel: otherKeyPressed)
            }
        default:
            break
        }
    }
}

// The Bitties-only shortcuts. Unlike the listen-only tap above, this one swallows them,
// so the front app never acts on them too (⌥⇧⌘V must not also paste-and-match-style).
final class ShortcutTap {
    struct Combo {
        let keyCode: Int64
        let modifiers: CGEventFlags
        let event: String
    }

    private static let all: CGEventFlags = [.maskCommand, .maskShift, .maskAlternate]
    static let combos = [
        Combo(keyCode: twoKeyCode, modifiers: [.maskCommand, .maskShift], event: "text-shortcut"),
        Combo(keyCode: fourKeyCode, modifiers: all, event: "agent-shortcut"),
        Combo(keyCode: fiveKeyCode, modifiers: all, event: "record-shortcut"),
        Combo(keyCode: 8, modifiers: all, event: "colour-shortcut"),
        Combo(keyCode: 3, modifiers: all, event: "style-shortcut"),
        Combo(keyCode: 9, modifiers: all, event: "plain-shortcut"),
        Combo(keyCode: 35, modifiers: all, event: "pin-shortcut"),
        Combo(keyCode: 4, modifiers: all, event: "history-shortcut"),
        Combo(keyCode: 46, modifiers: all, event: "markdown-shortcut"),
        // ⌥Space, the launcher; it no longer types a non-breaking space.
        Combo(keyCode: 49, modifiers: [.maskAlternate], event: "launcher-shortcut"),
    ]

    private let keycaps: FunctionKeyWatcher
    private var tap: CFMachPort?
    // Key-ups of swallowed key-downs are swallowed too, so apps never see half a press.
    private var swallowed = Set<Int64>()
    // Esc while an on-screen selection is open; true when it was used.
    var onEscape: () -> Bool = { false }
    // A plain Space while a picker is open; true when it was used, so the app in front never gets it.
    var onSpace: (_ isRepeat: Bool) -> Bool = { _ in false }

    init(keycaps: FunctionKeyWatcher) {
        self.keycaps = keycaps
    }

    // An active tap needs Accessibility; retries until it's granted.
    func installWhenAllowed() {
        if install() { return }
        Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] timer in
            guard let self, self.install() else { return }
            timer.invalidate()
        }
    }

    private func install() -> Bool {
        let mask = CGEventMask(1 << CGEventType.keyDown.rawValue) | CGEventMask(1 << CGEventType.keyUp.rawValue)
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .defaultTap,
            eventsOfInterest: mask,
            callback: { _, type, event, info in
                guard let info else { return Unmanaged.passUnretained(event) }
                let owner = Unmanaged<ShortcutTap>.fromOpaque(info).takeUnretainedValue()
                return owner.handle(type: type, event: event) ? nil : Unmanaged.passUnretained(event)
            },
            userInfo: Unmanaged.passUnretained(self).toOpaque()
        ) else { return false }
        self.tap = tap
        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        return true
    }

    // True when the event is ours and must not reach the front app.
    private func handle(type: CGEventType, event: CGEvent) -> Bool {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap { CGEvent.tapEnable(tap: tap, enable: true) }
            return false
        }
        let keyCode = event.getIntegerValueField(.keyboardEventKeycode)
        if type == .keyUp {
            guard swallowed.remove(keyCode) != nil else { return false }
            keycaps.trackKeycaps(type: type, event: event)
            return true
        }
        guard type == .keyDown else { return false }
        if keyCode == escapeKeyCode, onEscape() {
            swallowed.insert(keyCode)
            return true
        }
        let modifiers = event.flags.intersection([.maskCommand, .maskShift, .maskControl, .maskAlternate])
        if keyCode == spaceKeyCode, modifiers.isEmpty, onSpace(event.getIntegerValueField(.keyboardEventAutorepeat) != 0) {
            swallowed.insert(keyCode)
            return true
        }
        // ⌃⌥ window snapping only while its switch is on, so other window managers keep these keys.
        if Snap.enabled, modifiers == [.maskControl, .maskAlternate], let action = Snap.action(keyCode: keyCode) {
            swallowed.insert(keyCode)
            if event.getIntegerValueField(.keyboardEventAutorepeat) == 0 {
                // Off the tap's callback: a slow app mustn't get the tap disabled for timing out.
                DispatchQueue.main.async { Snap.perform(action) }
            }
            return true
        }
        guard let combo = Self.combos.first(where: { $0.keyCode == keyCode && $0.modifiers == modifiers }) else {
            return false
        }
        swallowed.insert(keyCode)
        keycaps.trackKeycaps(type: type, event: event)
        if event.getIntegerValueField(.keyboardEventAutorepeat) == 0 {
            emit(combo.event)
        }
        return true
    }
}

let dictation = Dictation()
let watcher = FunctionKeyWatcher(dictation: dictation)
let shortcutTap = ShortcutTap(keycaps: watcher)
let copiedOverlay = CopiedOverlay()
let captureTracker = CaptureTracker()
let scoopOverlay = ScoopOverlay()
let recorder = Recorder()
let copyWatcher = CopyWatcher()
let mixer = Mixer()
let clipboardHistory = ClipboardHistory()
let historyPanel = HistoryPanel(history: clipboardHistory)
let launcherPanel = LauncherPanel()
shortcutTap.onEscape = { Picker.cancelCurrent() || Loupe.cancelCurrent() || dictation.cancelHandsFree() }
shortcutTap.onSpace = { Picker.switchCurrent(isRepeat: $0) }

func showCopied() {
    guard let shot = captureTracker.finish(), scoopOverlay.play(shot) else {
        copiedOverlay.show()
        return
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + ScoopOverlay.pillDelay) { copiedOverlay.show() }
}

// No prompts at launch: setup asks for each permission once it has explained why (`perm-request`).
watcher.installWhenAllowed()
shortcutTap.installWhenAllowed()

// Switches from Bitties' prefs.json, sent at start and whenever one changes.
func setPref(_ name: String, _ on: Bool) {
    switch name {
    case "gif-clips": recorder.gif = on
    case "clean-links": copyWatcher.links = on
    case "shrink-images":
        copyWatcher.images = on
        Shrink.enabled = on
    case "clipboard-history":
        clipboardHistory.enabled = on
        if !on { historyPanel.close() }
    case "window-snap": Snap.enabled = on
    case "tidy-dictation":
        Tidy.enabled = on
        if on { Tidy.checkAvailability() }
    default: break
    }
}

// Zero-distance mouse move: macOS doesn't draw the screenshot crosshair until the mouse moves.
func nudgeCursor() {
    for delay in [0.15, 0.4] {
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
            guard let location = CGEvent(source: nil)?.location,
                  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: location, mouseButton: .left)
            else { return }
            move.post(tap: .cghidEventTap)
        }
    }
}

// Commands from the main process arrive one per line; EOF means Bitties quit.
Thread.detachNewThread {
    while let line = readLine(strippingNewline: true) {
        if line == "nudge-cursor" {
            DispatchQueue.main.async { nudgeCursor() }
        } else if line == "capture-start" {
            DispatchQueue.main.async { captureTracker.start() }
        } else if line == "show-copied" {
            DispatchQueue.main.async { showCopied() }
        } else if line.hasPrefix("ocr ") {
            let path = String(line.dropFirst(4))
            DispatchQueue.main.async { Capture.recognize(path: path) }
        } else if line.hasPrefix("copy-shot-path ") {
            let path = String(line.dropFirst(15))
            DispatchQueue.main.async { Capture.copyShot(path: path) }
        } else if line == "record-toggle" {
            DispatchQueue.main.async { recorder.toggle() }
        } else if line == "language" || line.hasPrefix("language ") {
            // Sent right after launch, so it also starts the first prepare().
            let id = String(line.dropFirst(8)).trimmingCharacters(in: .whitespaces)
            DispatchQueue.main.async { dictation.setLanguage(id) }
        } else if line.hasPrefix("pref ") {
            let parts = line.split(separator: " ")
            if parts.count == 3 {
                let name = String(parts[1])
                let on = parts[2] == "on"
                DispatchQueue.main.async { setPref(name, on) }
            }
        } else if line.hasPrefix("set-link ") {
            let parts = line.split(separator: " ", maxSplits: 2)
            if parts.count == 3, let count = Int(parts[1]) {
                let link = String(parts[2])
                DispatchQueue.main.async { copyWatcher.replace(changeCount: count, with: link) }
            }
        } else if line.hasPrefix("shrink-image ") {
            // `shrink-image <count> <width> <height> <jpeg|png>`, Rust's answer to `image-copied`.
            let parts = line.split(separator: " ")
            if parts.count == 5, let count = Int(parts[1]), let width = Int(parts[2]), let height = Int(parts[3]),
               width > 0, height > 0, parts[4] == "jpeg" || parts[4] == "png" {
                let jpeg = parts[4] == "jpeg"
                DispatchQueue.main.async { Shrink.apply(changeCount: count, width: width, height: height, jpeg: jpeg) }
            }
        } else if line.hasPrefix("convert ") {
            // `convert <id> <input>\t<output>`; Rust keeps tabs and newlines out of both paths.
            let rest = line.dropFirst(8)
            if let space = rest.firstIndex(of: " ") {
                let paths = rest[rest.index(after: space)...].split(separator: "\t", maxSplits: 1)
                let id = String(rest[..<space])
                if paths.count == 2 {
                    let (input, output) = (String(paths[0]), String(paths[1]))
                    DispatchQueue.main.async { Convert.start(id: id, input: input, output: output) }
                }
            }
        } else if line == "mixer-list" {
            DispatchQueue.main.async { mixer.list() }
        } else if line.hasPrefix("mixer-set ") {
            // `mixer-set <level> <app>`; app ids may hold spaces, so the id goes last.
            let parts = line.split(separator: " ", maxSplits: 2)
            if parts.count == 3, let level = Float(parts[1]) {
                let app = String(parts[2])
                DispatchQueue.main.async { mixer.set(app: app, level: level) }
            }
        } else if line == "paste-plain" {
            DispatchQueue.main.async { PlainPaste.paste() }
        } else if line.hasPrefix("pick ") {
            let kind = String(line.dropFirst(5))
            DispatchQueue.main.async { Picker.pickForShot(kind) }
        } else if line == "pick-colour" {
            DispatchQueue.main.async { Loupe.pick() }
        } else if line == "pin" {
            DispatchQueue.main.async { Pins.show() }
        } else if line == "history-show" {
            DispatchQueue.main.async { historyPanel.show() }
        } else if line == "history-close" {
            DispatchQueue.main.async { historyPanel.close() }
        } else if line == "launcher-show" {
            DispatchQueue.main.async { launcherPanel.toggle() }
        } else if line.hasPrefix("launcher-state ") {
            // `launcher-state <id> <on|off>`, so switch rows show On or Off.
            let parts = line.split(separator: " ")
            if parts.count == 3 {
                let id = String(parts[1])
                let on = parts[2] == "on"
                DispatchQueue.main.async { launcherPanel.setState(id, on: on) }
            }
        } else if line == "sound open" {
            DispatchQueue.main.async { Sfx.shared.play(.open) }
        } else if line == "sound soft" {
            DispatchQueue.main.async { Sfx.shared.play(.soft) }
        } else if line == "perms" {
            DispatchQueue.main.async { Permissions.report() }
        } else if line.hasPrefix("perm-request ") {
            let kind = String(line.dropFirst(13))
            DispatchQueue.main.async { Permissions.request(kind) }
        } else if line.hasPrefix("guide ") {
            // `guide <kind> <app path>`; the path may hold spaces, or be empty for a bare dev binary.
            let parts = line.split(separator: " ", maxSplits: 2, omittingEmptySubsequences: false)
            let kind = parts.count > 1 ? String(parts[1]) : ""
            let app = parts.count > 2 ? String(parts[2]) : ""
            DispatchQueue.main.async { Guide.start(kind: kind, app: app) }
        } else if line == "guide-stop" {
            DispatchQueue.main.async { Guide.stop() }
        } else if line.hasPrefix("fix ") {
            let id = String(line.dropFirst(4))
            DispatchQueue.main.async { Shortcuts.fix(id) }
        }
    }
    DispatchQueue.main.async {
        mixer.stopAll()
        dictation.shutdown()
        exit(0)
    }
}

// An accessory app can show the overlay without a Dock icon or ever taking focus.
let app = NSApplication.shared
_ = Permissions.screenAtLaunch
app.setActivationPolicy(.accessory)
app.run()
