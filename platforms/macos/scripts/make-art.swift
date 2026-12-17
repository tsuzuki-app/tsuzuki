// dmg用の画像を作る。使い方: swift make-art.swift <出力先ディレクトリ>
// AppIcon.iconset(iconutilでicnsにする)と、dmgの背景 background.png / background@2x.png を書く。
// 点の色はcore/src/status.rsのDOT_COLORS(Webサイトのロゴと同じ)。
import AppKit

let out = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : ".")
let dots: [NSColor] = [0x548BDF, 0x51B6DB, 0x49C5A6].map {
    NSColor(srgbRed: CGFloat($0 >> 16) / 255, green: CGFloat(($0 >> 8) & 0xFF) / 255,
            blue: CGFloat($0 & 0xFF) / 255, alpha: 1)
}

func png(_ px: Int, to url: URL, draw: (CGFloat) -> Void) throws {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8,
                               samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                               colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    try write(rep, w: px, h: px, to: url) { draw(CGFloat(px)) }
}

func write(_ rep: NSBitmapImageRep, w: Int, h: Int, to url: URL, draw: () -> Void) throws {
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    draw()
    NSGraphicsContext.restoreGraphicsState()
    try rep.representation(using: .png, properties: [:])!.write(to: url)
}

func icon(_ s: CGFloat) {
    let body = NSRect(x: s * 0.098, y: s * 0.098, width: s * 0.804, height: s * 0.804)
    let shadow = NSShadow()
    shadow.shadowColor = NSColor.black.withAlphaComponent(0.25)
    shadow.shadowBlurRadius = s * 0.02
    shadow.shadowOffset = NSSize(width: 0, height: -s * 0.01)
    NSGraphicsContext.saveGraphicsState()
    shadow.set()
    let path = NSBezierPath(roundedRect: body, xRadius: s * 0.18, yRadius: s * 0.18)
    NSColor.white.setFill()
    path.fill()
    NSGraphicsContext.restoreGraphicsState()
    NSGradient(colors: [NSColor(srgbRed: 1, green: 1, blue: 1, alpha: 1),
                        NSColor(srgbRed: 0.929, green: 0.945, blue: 0.965, alpha: 1)])!
        .draw(in: path, angle: -90)
    let r = s * 0.075
    for (i, c) in dots.enumerated() {
        c.setFill()
        let x = s * (0.5 + 0.19 * CGFloat(i - 1))
        NSBezierPath(ovalIn: NSRect(x: x - r, y: s * 0.5 - r, width: r * 2, height: r * 2)).fill()
    }
}

let set = out.appendingPathComponent("AppIcon.iconset")
try FileManager.default.createDirectory(at: set, withIntermediateDirectories: true)
for base in [16, 32, 128, 256, 512] {
    try png(base, to: set.appendingPathComponent("icon_\(base)x\(base).png"), draw: icon)
    try png(base * 2, to: set.appendingPathComponent("icon_\(base)x\(base)@2x.png"), draw: icon)
}

// 背景: 660x400pt。アプリは(170,190)、Applicationsは(490,190)に置く(make-dmg.sh)。
func background(scale: Int) throws {
    let w = 660 * scale, h = 400 * scale
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8,
                               samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                               colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    rep.size = NSSize(width: 660, height: 400)
    let name = scale == 1 ? "background.png" : "background@2x.png"
    try write(rep, w: w, h: h, to: out.appendingPathComponent(name)) {
        let ctx = NSGraphicsContext.current!.cgContext
        ctx.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
        NSColor(srgbRed: 0.965, green: 0.969, blue: 0.976, alpha: 1).setFill()
        NSRect(x: 0, y: 0, width: 660, height: 400).fill()
        // 矢印(Finderの座標は上が0なので、y=210で下から測る)
        let gray = NSColor(srgbRed: 0.55, green: 0.57, blue: 0.60, alpha: 1)
        gray.setStroke()
        let p = NSBezierPath()
        p.lineWidth = 4; p.lineCapStyle = .round; p.lineJoinStyle = .round
        p.move(to: NSPoint(x: 280, y: 210)); p.line(to: NSPoint(x: 380, y: 210))
        p.move(to: NSPoint(x: 360, y: 230)); p.line(to: NSPoint(x: 382, y: 210)); p.line(to: NSPoint(x: 360, y: 190))
        p.stroke()
        let para = NSMutableParagraphStyle(); para.alignment = .center
        let text = NSAttributedString(string: "Tsuzuki を Applications にドラッグして入れます", attributes: [
            .font: NSFont.systemFont(ofSize: 14), .foregroundColor: gray, .paragraphStyle: para])
        text.draw(in: NSRect(x: 0, y: 70, width: 660, height: 24))
    }
}
try background(scale: 1)
try background(scale: 2)
