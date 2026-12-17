import AppKit

/// The menu bar icon: three dots whose colors show the status, hopping while a prediction is
/// pending, with a check under the third dot after the sensitive information filter acted. The
/// layout is that of the Windows tray icon.
enum StatusIcon {
    private static let size: CGFloat = 18

    /// `colors` are `0xRRGGBB`. `elapsed` is the time into the animation, nil at rest.
    static func image(colors: [UInt32], elapsed: Double?, badge: Bool) -> NSImage {
        // The handler runs again when the menu bar's appearance changes, so that the check
        // stays the opposite of the bar.
        NSImage(size: NSSize(width: size, height: size), flipped: true) { _ in
            let radius = size * 0.15
            for (index, color) in colors.prefix(3).enumerated() {
                NSColor(srgbRed: CGFloat(color >> 16) / 255, green: CGFloat((color >> 8) & 0xFF) / 255,
                        blue: CGFloat(color & 0xFF) / 255, alpha: 1).setFill()
                let lift = elapsed.map { PendingDots.lift(at: $0, dot: index) } ?? 0
                let x = size * (0.2 + 0.3 * CGFloat(index))
                let y = size * (0.5 - 0.12 * lift)
                NSBezierPath(ovalIn: NSRect(x: x - radius, y: y - radius,
                                            width: radius * 2, height: radius * 2)).fill()
            }
            if badge {
                let check = NSBezierPath()
                check.move(to: NSPoint(x: size * 0.65, y: size * 0.84))
                check.line(to: NSPoint(x: size * 0.76, y: size * 0.95))
                check.line(to: NSPoint(x: size * 0.97, y: size * 0.72))
                check.lineWidth = 1.5
                NSColor.labelColor.setStroke()
                check.stroke()
            }
            return true
        }
    }
}
