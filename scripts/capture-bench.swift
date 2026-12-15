// AppKit component timings only. Never install a tap, show panels or read the desktop.
func emit(_ event: String, _ fields: [String: String] = [:]) { fatalError(event) }

extension Picker {
    static func render(window: Bool) {
        let picker = Picker(mode: window ? .window : .area, switches: true,
                            hints: [.area: "Drag an area", .window: "Click a window"]) { _ in }
        let view = SelectionView(frame: NSRect(x: 0, y: 0, width: 1440, height: 900),
                                 picker: picker, screen: NSScreen.main!)
        view.showsHint = true
        withExtendedLifetime(picker) { renderView(view) }
    }
}

func renderView(_ view: NSView) {
    let image = NSImage(size: view.bounds.size)
    image.lockFocus()
    view.draw(view.bounds)
    image.unlockFocus()
}

func measure(_ name: String, _ body: () -> Void) {
    let start = DispatchTime.now().uptimeNanoseconds
    body()
    let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1e6
    print("BENCH:span \(name) \(elapsed)")
}

let scenario = CommandLine.arguments[1]
let windowMode = scenario.contains("window")
let large = scenario.contains("large")
let width = large ? 3840 : 800
let height = large ? 2160 : 600
let board = NSPasteboard.withUniqueName()
defer { board.releaseGlobally() }
func exercise(_ prefix: String) {
    if scenario == "control" {
        measure("lookup") {
            let modifiers: CGEventFlags = [.maskAlternate]
            let combo = ShortcutTap.combos.first { $0.keyCode == 49 && $0.modifiers == modifiers }
            precondition(combo?.event == "launcher-shortcut")
        }
        return
    }
    let image = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: width * 4, bitsPerPixel: 32)!
    image.bitmapData!.withMemoryRebound(to: UInt32.self, capacity: width * height) { pixels in
        for index in 0..<(width * height) { pixels[index] = 0xff000000 | (UInt32(index) &* 197) }
    }
    measure(prefix + "picker-draw") { Picker.render(window: windowMode) }
    var png = Data()
    measure(prefix + "png-private-copy") {
        png = image.representation(using: .png, properties: [:])!
        board.clearContents()
        precondition(board.setData(png, forType: .png))
    }
    var result: Data!
    measure(prefix + "read-decode-pill-draw") {
        result = board.data(forType: .png)
        let bitmap = NSBitmapImageRep(data: result)!
        precondition(bitmap.cgImage?.width == width && bitmap.pixelsHigh == height)
        renderView(CopiedView())
    }
    precondition(board.types?.contains(.png) == true && png == result)
    // Compare decoded pixels, not just the pasteboard payload, outside the timed spans.
    let decoded = NSBitmapImageRep(data: result)!
    precondition(decoded.bytesPerRow == image.bytesPerRow && decoded.bitsPerPixel == 32)
    precondition(memcmp(decoded.bitmapData!, image.bitmapData!, height * image.bytesPerRow) == 0)
}
if scenario.contains("repeat") {
    for _ in 0..<3 { autoreleasepool { exercise("warm-") } }
}
exercise("")
print("ok")
