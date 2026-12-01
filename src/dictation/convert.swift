// Utilities › Convert: images through ImageIO, video and audio through AVFoundation.
// Rust picks a free path next to the original; the original is never touched.
import AVFoundation
import AppKit
import ImageIO

enum Convert {
    private static var busy = false
    private static let imageTypes: [String: String] = [
        "png": "public.png",
        "jpeg": "public.jpeg",
        "heic": "public.heic",
        "tiff": "public.tiff",
        "gif": "com.compuserve.gif",
    ]
    private static let smallerQuality = 0.75

    // `convert <id> <input>\t<output>`.
    static func start(id: String, input: String, output: String) {
        guard !busy else {
            emit("convert-error", ["message": "Already converting a file."])
            return
        }
        let source = URL(fileURLWithPath: input)
        let destination = URL(fileURLWithPath: output)
        guard !FileManager.default.fileExists(atPath: destination.path) else {
            emit("convert-error", ["message": "\(destination.lastPathComponent) already exists."])
            return
        }
        busy = true
        if id == "smaller" || imageTypes[id] != nil {
            DispatchQueue.global(qos: .userInitiated).async {
                let error = image(id, from: source, to: destination)
                DispatchQueue.main.async { finish(destination, error: error) }
            }
        } else if let (preset, fileType) = media(id) {
            export(source, to: destination, preset: preset, fileType: fileType)
        } else {
            finish(destination, error: "Bitties can't make that format.")
        }
    }

    private static func finish(_ destination: URL, error: String?) {
        busy = false
        guard let error else {
            emit("convert-done", ["text": destination.path])
            return
        }
        // A half-written copy is Bitties' own; the path was free when the conversion started.
        try? FileManager.default.removeItem(at: destination)
        emit("convert-error", ["message": error])
    }

    // An error message, or nil when the copy was written.
    private static func image(_ id: String, from source: URL, to destination: URL) -> String? {
        guard let data = try? Data(contentsOf: source),
              let reader = CGImageSourceCreateWithData(data as CFData, nil),
              let sourceType = CGImageSourceGetType(reader) as String?,
              let size = Shrink.pixelSize(data) else { return "Couldn't read that image." }
        let properties = CGImageSourceCopyPropertiesAtIndex(reader, 0, nil) as? [CFString: Any] ?? [:]
        let hasAlpha = properties[kCGImagePropertyHasAlpha] as? Bool ?? false
        let type = id == "smaller" ? sourceType : imageTypes[id] ?? "public.png"
        let writable = CGImageDestinationCopyTypeIdentifiers() as? [String] ?? []
        guard writable.contains(type) else { return "macOS can't write that format. Pick another one." }
        // Upright pixels, so the copy needs no orientation tag; capped for a smaller copy.
        let longSide = id == "smaller" ? min(Shrink.maxSide, max(size.width, size.height)) : max(size.width, size.height)
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: longSide,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard var image = CGImageSourceCreateThumbnailAtIndex(reader, 0, options as CFDictionary) else {
            return "Couldn't read that image."
        }
        if type == "public.jpeg", hasAlpha, let flat = onWhite(image) { image = flat }
        let lossy = ["public.jpeg", "public.heic"].contains(type)
        let quality: Double? = lossy ? (id == "smaller" ? smallerQuality : 0.9) : nil
        guard let encoded = Shrink.encode(image, as: type, quality: quality) else { return "Couldn't convert that image." }
        if id == "smaller", encoded.count >= data.count { return "That image is already as small as it gets." }
        do {
            try encoded.write(to: destination, options: .withoutOverwriting)
        } catch {
            return "Couldn't save \(destination.lastPathComponent): \(error.localizedDescription)"
        }
        return nil
    }

    // JPEG has no transparency; see-through parts turn white instead of black.
    private static func onWhite(_ image: CGImage) -> CGImage? {
        guard let context = CGContext(
            data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
        ) else { return nil }
        let rect = CGRect(x: 0, y: 0, width: image.width, height: image.height)
        context.setFillColor(.white)
        context.fill(rect)
        context.draw(image, in: rect)
        return context.makeImage()
    }

    private static func media(_ id: String) -> (String, AVFileType)? {
        switch id {
        case "mp4": (AVAssetExportPresetHighestQuality, .mp4)
        case "mp4-hevc": (AVAssetExportPresetHEVCHighestQuality, .mp4)
        case "mov": (AVAssetExportPresetPassthrough, .mov)
        case "m4a": (AVAssetExportPresetAppleM4A, .m4a)
        default: nil
        }
    }

    private static func export(_ source: URL, to destination: URL, preset: String, fileType: AVFileType) {
        guard let session = AVAssetExportSession(asset: AVURLAsset(url: source), presetName: preset) else {
            finish(destination, error: "Couldn't convert that file.")
            return
        }
        session.shouldOptimizeForNetworkUse = fileType == .mp4
        Task {
            let progress = Task {
                for await state in session.states(updateInterval: 0.5) {
                    if case let .exporting(progress) = state {
                        emit("convert-progress", ["text": String(progress.fractionCompleted)])
                    }
                }
            }
            var failure: String?
            do {
                try await session.export(to: destination, as: fileType)
            } catch {
                failure = "Couldn't convert it: \(error.localizedDescription)"
            }
            progress.cancel()
            let error = failure
            await MainActor.run { finish(destination, error: error) }
        }
    }
}
