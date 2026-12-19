// Finder uses points. dmgbuild combines these representations into a Retina TIFF.
import AppKit

let cache = URL(fileURLWithPath: CommandLine.arguments[1])
let version = CommandLine.arguments[2]
let width = 660, height = 428
let bounds = CGRect(x: 0, y: 0, width: width, height: height)
func color(_ hex: Int, _ a: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat((hex >> 16) & 255) / 255,
            green: CGFloat((hex >> 8) & 255) / 255,
            blue: CGFloat(hex & 255) / 255, alpha: a)
}
func label(_ title: String, at top: CGFloat, size: CGFloat, weight: NSFont.Weight, ink: Int) {
    let string = NSAttributedString(string: title, attributes: [
        .font: NSFont.systemFont(ofSize: size, weight: weight), .foregroundColor: color(ink)
    ])
    let rect = string.size()
    string.draw(at: NSPoint(x: round((bounds.width - rect.width) / 2),
                             y: bounds.height - top - rect.height))
}
func render(_ arch: String, _ labelText: String, _ scale: Int) throws {
    let directory = cache.appendingPathComponent(arch)
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: width * scale, pixelsHigh: height * scale,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    rep.size = bounds.size
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    NSGradient(colors: [color(0xeaf4ff), color(0xf9fbff), color(0xe9f6ff)])!.draw(in: bounds, angle: 48)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current!.cgContext.translateBy(x: 0, y: bounds.height - 396)
    for i in 0..<10 {
        let d = CGFloat(i) * 11
        let line = NSBezierPath()
        line.move(to: NSPoint(x: -20, y: 302 - d))
        line.curve(to: NSPoint(x: 210 - d, y: 405),
                   controlPoint1: NSPoint(x: 85 - d, y: 325 - d),
                   controlPoint2: NSPoint(x: 66 - d / 3, y: 409 - d / 4))
        line.lineWidth = 0.9
        color(0x478ed5, 0.12).setStroke()
        line.stroke()
        line.transform(using: AffineTransform(m11: -1, m12: 0, m21: 0, m22: -1, tX: 660, tY: 396))
        line.stroke()
    }
    let arrow = NSBezierPath()
    arrow.move(to: NSPoint(x: 292, y: 193))
    arrow.line(to: NSPoint(x: 368, y: 193))
    arrow.move(to: NSPoint(x: 352, y: 209))
    arrow.line(to: NSPoint(x: 368, y: 193))
    arrow.line(to: NSPoint(x: 352, y: 177))
    arrow.lineCapStyle = .round
    arrow.lineJoinStyle = .round
    arrow.lineWidth = 4.5
    color(0x357adc).setStroke()
    arrow.stroke()
    NSGraphicsContext.restoreGraphicsState()
    label("Doudive", at: 31, size: 31, weight: .bold, ink: 0x102e59)
    label("将 Doudive 拖到右侧的「应用程序」文件夹", at: 79, size: 15, weight: .medium, ink: 0x405d80)
    label("小月点刀（@xiaoyuediandao）   ·   v\(version)   ·   \(labelText)", at: 312, size: 12, weight: .medium, ink: 0x44617f)
    label("github.com/xiaoyuediandao/Doudive", at: 332, size: 11, weight: .regular, ink: 0x587493)
    NSGraphicsContext.restoreGraphicsState()
    let file = directory.appendingPathComponent(scale == 1 ? "install.png" : "install@2x.png")
    try rep.representation(using: .png, properties: [:])!.write(to: file)
}

for scale in [1, 2] {
    try render("arm64", "Apple 芯片 · M 系列", scale)
    try render("x86_64", "Intel", scale)
}
