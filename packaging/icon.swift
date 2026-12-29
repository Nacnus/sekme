// Uygulama simgesini çizer:
//   swift packaging/icon.swift Sekme.iconset
//   iconutil -c icns Sekme.iconset -o packaging/Sekme.icns
import AppKit

let out = CommandLine.arguments[1]
try FileManager.default.createDirectory(atPath: out, withIntermediateDirectories: true)

func color(_ hex: Int, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(
        srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255,
        blue: CGFloat(hex & 255) / 255, alpha: alpha)
}

/// 1024 birimlik tuvalde, arkadan öne üç pencere.
func draw() {
    let body = NSBezierPath(
        roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 185, yRadius: 185)
    NSGradient(starting: color(0x4F7DF3), ending: color(0x1E2F8F))!.draw(in: body, angle: -90)
    body.addClip()
    for (x, y, alpha) in [(390.0, 470.0, 0.35), (310.0, 380.0, 0.6), (230.0, 290.0, 1.0)] {
        let frame = NSRect(x: x, y: y, width: 420, height: 290)
        let window = NSBezierPath(roundedRect: frame, xRadius: 36, yRadius: 36)
        NSGraphicsContext.saveGraphicsState()
        let shadow = NSShadow()
        shadow.shadowColor = color(0x0A1450, 0.45)
        shadow.shadowBlurRadius = 28
        shadow.shadowOffset = NSSize(width: 0, height: -8)
        shadow.set()
        color(0xFFFFFF, alpha).setFill()
        window.fill()
        NSGraphicsContext.restoreGraphicsState()
        guard alpha == 1 else { continue }
        for (i, dot) in [0xFF5F57, 0xFEBC2E, 0x28C840].enumerated() {
            color(dot).setFill()
            NSBezierPath(
                ovalIn: NSRect(x: x + 34 + Double(i) * 50, y: y + 226, width: 32, height: 32)
            ).fill()
        }
        color(0xD5DDF5).setFill()
        for (row, width) in [(0.0, 352.0), (1.0, 260.0)] {
            NSBezierPath(
                roundedRect: NSRect(x: x + 34, y: y + 130 - row * 66, width: width, height: 34),
                xRadius: 17, yRadius: 17
            ).fill()
        }
    }
}

for side in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let px = side * scale
        let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8,
            samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
            bytesPerRow: 0, bitsPerPixel: 0)!
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        let shrink = NSAffineTransform()
        shrink.scale(by: CGFloat(px) / 1024)
        shrink.concat()
        draw()
        NSGraphicsContext.restoreGraphicsState()
        let name = "icon_\(side)x\(side)\(scale == 2 ? "@2x" : "").png"
        try rep.representation(using: .png, properties: [:])!
            .write(to: URL(fileURLWithPath: out).appendingPathComponent(name))
    }
}
