// Draws the Bitties app icon (Snap peeking up and winking on an oat squircle) into icon.iconset.
// Run with `hutch run icon`; Electrobun turns icon.iconset into the app's .icns at build time.
import AppKit

func rgb(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: r, green: g, blue: b, alpha: a)
}

// The app's palette: oat, deep brown ink and tomato.
let oatTop = rgb(0.99, 0.972, 0.94)
let oatBottom = rgb(0.924, 0.875, 0.817)
let tomato = rgb(0.74, 0.238, 0.108)
let paper = rgb(0.978, 0.958, 0.927)
let rim = rgb(0.674, 0.608, 0.547, 0.45)
let shadowInk = rgb(0.128, 0.071, 0.033, 0.32)
let softInk = rgb(0.261, 0.146, 0.093, 0.22)

// macOS's icon grid: an 824 pt squircle centred on a 1024 pt canvas. A superellipse (n = 5) is close to Apple's curve.
func squircle() -> CGPath {
    let path = CGMutablePath()
    let centre: CGFloat = 512, radius: CGFloat = 412, n: CGFloat = 5, steps = 720
    for step in 0..<steps {
        let t = CGFloat(step) / CGFloat(steps) * 2 * .pi
        let c = cos(t), s = sin(t)
        let point = CGPoint(
            x: centre + radius * (c < 0 ? -1 : 1) * pow(abs(c), 2 / n),
            y: centre + radius * (s < 0 ? -1 : 1) * pow(abs(s), 2 / n)
        )
        if step == 0 { path.move(to: point) } else { path.addLine(to: point) }
    }
    path.closeSubpath()
    return path
}

// Snap in its 40-unit artwork space (y down), the same shapes as the app's dock.
func drawSnap(_ ctx: CGContext) {
    ctx.setFillColor(tomato)
    ctx.addPath(CGPath(roundedRect: CGRect(x: 15, y: 5, width: 10, height: 7), cornerWidth: 2, cornerHeight: 2, transform: nil))
    ctx.addPath(CGPath(roundedRect: CGRect(x: 6, y: 10, width: 28, height: 24), cornerWidth: 7, cornerHeight: 7, transform: nil))
    ctx.fillPath()
    // One eye open, one winking, like Snap in the "snap!" pill.
    ctx.setFillColor(paper)
    ctx.fillEllipse(in: CGRect(x: 15.5 - 2.7, y: 19.5 - 2.7, width: 5.4, height: 5.4))
    ctx.setStrokeColor(paper)
    ctx.setLineWidth(2.2)
    ctx.setLineCap(.round)
    ctx.move(to: CGPoint(x: 21.4, y: 19.5))
    ctx.addQuadCurve(to: CGPoint(x: 27.6, y: 19.5), control: CGPoint(x: 24.5, y: 22.3))
    ctx.strokePath()
}

func drawIcon(_ ctx: CGContext, pixels: Int) {
    let scale = CGFloat(pixels) / 1024
    // Shadow offsets ignore the CTM and stay in y-up device space, so "down" is negative.
    let shadow = { (dy: CGFloat, blur: CGFloat, color: CGColor) in
        ctx.setShadow(offset: CGSize(width: 0, height: -dy * scale), blur: blur * scale, color: color)
    }
    ctx.translateBy(x: 0, y: CGFloat(pixels))
    ctx.scaleBy(x: scale, y: -scale)
    let shape = squircle()

    ctx.saveGState()
    shadow(12, 28, shadowInk)
    ctx.addPath(shape)
    ctx.setFillColor(oatBottom)
    ctx.fillPath()
    ctx.restoreGState()

    ctx.saveGState()
    ctx.addPath(shape)
    ctx.clip()
    let space = CGColorSpace(name: CGColorSpace.sRGB)!
    let oat = CGGradient(colorsSpace: space, colors: [oatTop, oatBottom] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(oat, start: CGPoint(x: 0, y: 100), end: CGPoint(x: 0, y: 924), options: [])
    let glow = CGGradient(colorsSpace: space, colors: [rgb(1, 1, 1, 0.55), rgb(1, 1, 1, 0)] as CFArray, locations: [0, 1])!
    ctx.drawRadialGradient(glow, startCenter: CGPoint(x: 512, y: 430), startRadius: 0, endCenter: CGPoint(x: 512, y: 430), endRadius: 512, options: [])

    // Snap rises from the bottom edge; the squircle crops its body.
    ctx.saveGState()
    shadow(14, 24, softInk)
    ctx.beginTransparencyLayer(auxiliaryInfo: nil)
    ctx.translateBy(x: 512, y: 640)
    ctx.scaleBy(x: 24, y: 24)
    ctx.translateBy(x: -20, y: -19.5)
    drawSnap(ctx)
    ctx.endTransparencyLayer()
    ctx.restoreGState()

    let gloss = CGGradient(colorsSpace: space, colors: [rgb(1, 1, 1, 0.26), rgb(1, 1, 1, 0)] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(gloss, start: CGPoint(x: 0, y: 100), end: CGPoint(x: 0, y: 400), options: [])
    ctx.restoreGState()

    ctx.addPath(shape)
    ctx.setStrokeColor(rim)
    ctx.setLineWidth(3)
    ctx.strokePath()
}

func png(pixels: Int) -> Data {
    let ctx = CGContext(
        data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    )!
    ctx.interpolationQuality = .high
    drawIcon(ctx, pixels: pixels)
    let rep = NSBitmapImageRep(cgImage: ctx.makeImage()!)
    return rep.representation(using: .png, properties: [:])!
}

let output = URL(fileURLWithPath: CommandLine.arguments.dropFirst().first ?? "icon.iconset")
try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
for points in [16, 32, 128, 256, 512] {
    for factor in [1, 2] {
        let name = "icon_\(points)x\(points)\(factor == 2 ? "@2x" : "").png"
        try png(pixels: points * factor).write(to: output.appendingPathComponent(name))
    }
}
print("wrote \(output.path)")
