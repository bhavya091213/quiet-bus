// Draws the Quietbus icon, three mixer faders with one lit lamp, into a folder
// that iconutil understands. Run through make-icon.sh.
import AppKit

func color(_ hex: Int) -> CGColor {
    CGColor(
        srgbRed: CGFloat(hex >> 16 & 0xff) / 255, green: CGFloat(hex >> 8 & 0xff) / 255,
        blue: CGFloat(hex & 0xff) / 255, alpha: 1)
}

func box(_ context: CGContext, _ rect: CGRect, radius: CGFloat, _ hex: Int) {
    context.setFillColor(color(hex))
    context.addPath(
        CGPath(roundedRect: rect, cornerWidth: radius, cornerHeight: radius, transform: nil))
    context.fillPath()
}

// Everything is placed on a 1024-point square, with Apple's 100-point margin.
func draw(_ context: CGContext) {
    box(context, CGRect(x: 100, y: 100, width: 824, height: 824), radius: 185, 0x4f636f)
    let faders: [(x: CGFloat, level: CGFloat)] = [(302, 330), (512, 560), (722, 440)]
    for fader in faders {
        box(context, CGRect(x: fader.x - 22, y: 230, width: 44, height: 480), radius: 22, 0x1a242a)
        box(context, CGRect(x: fader.x - 75, y: fader.level - 48, width: 150, height: 96), radius: 22, 0xf3f1e7)
        box(context, CGRect(x: fader.x - 75, y: fader.level - 8, width: 150, height: 16), radius: 0, 0x1c272d)
        let lamp = fader.x == 512 ? 0xf0c365 : 0x384852
        box(context, CGRect(x: fader.x - 34, y: 762, width: 68, height: 68), radius: 34, lamp)
    }
}

func png(pixels: Int) -> Data? {
    guard
        let space = CGColorSpace(name: CGColorSpace.sRGB),
        let context = CGContext(
            data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
            space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { return nil }
    context.scaleBy(x: CGFloat(pixels) / 1024, y: CGFloat(pixels) / 1024)
    draw(context)
    return context.makeImage().flatMap {
        NSBitmapImageRep(cgImage: $0).representation(using: .png, properties: [:])
    }
}

guard CommandLine.arguments.count == 2 else { fatalError("usage: draw.swift folder.iconset") }
let folder = URL(fileURLWithPath: CommandLine.arguments[1])
for points in [16, 32, 128, 256, 512] {
    for (scale, suffix) in [(1, ""), (2, "@2x")] {
        guard let data = png(pixels: points * scale) else { fatalError("could not draw the icon") }
        try data.write(to: folder.appendingPathComponent("icon_\(points)x\(points)\(suffix).png"))
    }
}
