// Shrink copied images: Rust picks the size and format (`shrink-image`), this does the pixels.
import AppKit
import ImageIO

enum Shrink {
    static var enabled = false
    // Rust's shrink::MAX_SIDE, for agent shots, which never leave the helper.
    static let maxSide = 1920
    private static let jpegQuality = 0.85
    private static let jpegType = NSPasteboard.PasteboardType("public.jpeg")
    private static let queue = DispatchQueue(label: "bitties.shrink", qos: .userInitiated)

    // Replaces the copy only when it's at least a fifth smaller, and only if nothing newer was copied meanwhile.
    static func apply(changeCount: Int, width: Int, height: Int, jpeg: Bool) {
        let pasteboard = NSPasteboard.general
        guard enabled, pasteboard.changeCount == changeCount,
              let item = pasteboard.pasteboardItems?.first else { return }
        let wasPNG = item.types.contains(.png)
        guard let original = item.data(forType: wasPNG ? .png : .tiff) else { return }
        queue.async {
            guard let (image, resized) = scaled(original, longSide: max(width, height)) else { return }
            // Apps that only paste PNG (browsers, terminals asking for «class PNGf») always get a PNG.
            let png = !resized && wasPNG ? original : encode(image, jpeg: false)
            let jpg = jpeg ? encode(image, jpeg: true) : nil
            // Flat UI screenshots often come out smaller as PNG; the smaller one leads.
            let leadJPEG = jpg != nil && (png == nil || jpg!.count < png!.count)
            guard let small = leadJPEG ? jpg : png,
                  // Rust's shrink::worth_keeping.
                  small.count * 5 <= original.count * 4 else { return }
            DispatchQueue.main.async {
                guard NSPasteboard.general.changeCount == changeCount else { return }
                clipboardHistory.forget(changeCount: changeCount)
                let shrunk = NSPasteboardItem()
                if leadJPEG { shrunk.setData(small, forType: jpegType) }
                if let png { shrunk.setData(png, forType: .png) }
                writePasteboard { $0.writeObjects([shrunk]) }
                emit("image-shrunk", ["text": "\(original.count) \(small.count)"])
            }
        }
    }

    // An agent shot capped at `maxSide`, still a PNG; nil when it's already small enough.
    static func downscaledPNG(_ data: Data) -> Data? {
        guard let size = pixelSize(data), max(size.width, size.height) > maxSide,
              let (image, _) = scaled(data, longSide: maxSide) else { return nil }
        return encode(image, jpeg: false)
    }

    static func pixelSize(_ data: Data) -> (width: Int, height: Int)? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int else { return nil }
        return (width, height)
    }

    // The image with its long side at most `longSide`, and whether it had to shrink.
    static func scaled(_ data: Data, longSide: Int) -> (CGImage, Bool)? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let size = pixelSize(data) else { return nil }
        if max(size.width, size.height) <= longSide {
            return CGImageSourceCreateImageAtIndex(source, 0, nil).map { ($0, false) }
        }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: longSide,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary).map { ($0, true) }
    }

    static func encode(_ image: CGImage, jpeg: Bool) -> Data? {
        encode(image, as: jpeg ? "public.jpeg" : "public.png", quality: jpeg ? jpegQuality : nil)
    }

    static func encode(_ image: CGImage, as type: String, quality: Double?) -> Data? {
        let out = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(out, type as CFString, 1, nil) else { return nil }
        var properties: [CFString: Any] = [:]
        if let quality { properties[kCGImageDestinationLossyCompressionQuality] = quality }
        CGImageDestinationAddImage(destination, image, properties as CFDictionary)
        guard CGImageDestinationFinalize(destination) else { return nil }
        return out as Data
    }
}
