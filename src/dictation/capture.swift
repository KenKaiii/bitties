// Screen capture helpers: text and QR codes from a screenshot, agent shots, the colour picker.
import AppKit
import Vision

enum Capture {
    // Reads a QR code's payload, or else the text, from a screenshot; deletes the file afterwards.
    static func recognize(path: String) {
        // Vision can't be cancelled mid-read, so a slow read reports an error and its late result is dropped.
        var done = false
        DispatchQueue.main.asyncAfter(deadline: .now() + readLimit) {
            guard !done else { return }
            done = true
            _ = captureTracker.finish()
            Sfx.shared.play(.soft)
            emit("capture-error", ["message": "Reading the text took too long. Try a smaller area."])
        }
        DispatchQueue.global(qos: .userInitiated).async {
            let url = URL(fileURLWithPath: path)
            let result = read(url)
            try? FileManager.default.removeItem(at: url)
            DispatchQueue.main.async {
                guard !done else { return }
                done = true
                guard let result, !result.isEmpty else {
                    _ = captureTracker.finish()
                    Sfx.shared.play(.soft)
                    emit("text-empty", ["message": "No text found."])
                    return
                }
                writePasteboard { $0.setString(result, forType: .string) }
                showCopied()
                emit("text-copied", ["text": result])
            }
        }
    }

    private static let readLimit: TimeInterval = 10

    private static func read(_ url: URL) -> String? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else { return nil }
        let text = VNRecognizeTextRequest()
        text.recognitionLevel = .accurate
        text.usesLanguageCorrection = true
        // Automatic language detection never returned inside the helper; the Mac's own languages read in ~0.1 s.
        text.recognitionLanguages = languages(for: text)
        let codes = VNDetectBarcodesRequest()
        codes.symbologies = [.qr]
        do {
            try VNImageRequestHandler(cgImage: image).perform([codes, text])
        } catch {
            return nil
        }
        if let payload = codes.results?.compactMap(\.payloadStringValue).first(where: { !$0.isEmpty }) {
            return payload
        }
        let lines = (text.results ?? []).compactMap { $0.topCandidates(1).first?.string }
        return lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    // The Mac's preferred languages that Vision can read, in order; Vision's default when none match.
    private static func languages(for request: VNRecognizeTextRequest) -> [String] {
        let supported = (try? request.supportedRecognitionLanguages()) ?? []
        let preferred = Locale.preferredLanguages.compactMap { code -> String? in
            if supported.contains(code) { return code }
            let base = Locale(identifier: code).language.languageCode?.identifier ?? code
            return supported.first { $0 == base || $0.hasPrefix(base + "-") }
        }
        var seen = Set<String>()
        let ordered = preferred.filter { seen.insert($0).inserted }
        return ordered.isEmpty ? request.recognitionLanguages : ordered
    }

    // One clipboard item holding the PNG and its path: image-aware apps take the picture, terminals the path.
    static func copyShot(path: String) {
        guard var data = FileManager.default.contents(atPath: path) else {
            Sfx.shared.play(.soft)
            emit("capture-error", ["message": "The screenshot file went missing."])
            return
        }
        // Stays a PNG, so the path on the clipboard still names what's in the file.
        if Shrink.enabled, let smaller = Shrink.downscaledPNG(data),
           (try? smaller.write(to: URL(fileURLWithPath: path), options: .atomic)) != nil {
            data = smaller
        }
        let file = URL(fileURLWithPath: path)
        MediaRetention.prune(file.deletingLastPathComponent(), clips: false)
        MediaRetention.mark(file)
        let item = NSPasteboardItem()
        item.setData(data, forType: .png)
        item.setString(path, forType: .string)
        writePasteboard { $0.writeObjects([item]) }
        AgentNote.remember(path: path, data: data)
        showCopied()
    }

    private static var sampler: NSColorSampler?

    // macOS's magnifier, when the loupe can't freeze the screens; clicking a pixel copies it, Esc gives up.
    static func sample() {
        guard sampler == nil else { return }
        let picker = NSColorSampler()
        sampler = picker
        picker.show { colour in
            DispatchQueue.main.async {
                sampler = nil
                copyColour(colour.flatMap(hex))
            }
        }
    }

    // Puts a picked #RRGGBB on the clipboard; nil means the pick was cancelled.
    static func copyColour(_ hex: String?) {
        guard let hex else {
            Sfx.shared.play(.soft)
            return
        }
        writePasteboard { $0.setString(hex, forType: .string) }
        copiedOverlay.show()
        emit("colour-copied", ["text": hex])
    }

    static func hex(_ colour: NSColor) -> String? {
        guard let srgb = colour.usingColorSpace(.sRGB) else { return nil }
        let channel = { (value: CGFloat) in Int((min(max(value, 0), 1) * 255).rounded()) }
        return String(format: "#%02X%02X%02X", channel(srgb.redComponent), channel(srgb.greenComponent), channel(srgb.blueComponent))
    }
}

// Point & Tell: words dictated right after an agent shot, in the same app, ride along with it.
enum AgentNote {
    private static let window: TimeInterval = 30
    private static var last: (path: String, data: Data, changeCount: Int, front: pid_t, at: Date)?

    static func remember(path: String, data: Data) {
        guard let front = NSWorkspace.shared.frontmostApplication?.processIdentifier else {
            last = nil
            return
        }
        last = (path, data, NSPasteboard.general.changeCount, front, Date())
    }

    // Only while the shot is under 30 s old, still on the clipboard, and its app is still in front;
    // otherwise (say, after pasting it into a terminal) dictation pastes as usual.
    static func attach(_ note: String) -> Bool {
        guard let shot = last else { return false }
        last = nil
        guard Date().timeIntervalSince(shot.at) < window,
              NSPasteboard.general.changeCount == shot.changeCount,
              NSWorkspace.shared.frontmostApplication?.processIdentifier == shot.front else { return false }
        let item = NSPasteboardItem()
        item.setData(shot.data, forType: .png)
        item.setString("\(shot.path) \(note)", forType: .string)
        writePasteboard { $0.writeObjects([item]) }
        return true
    }
}
