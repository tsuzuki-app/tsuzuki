import AppKit

/// The indicator shown while a prediction is pending: three dots that hop in turn. Sizes, colors,
/// timing and opacity match the Windows overlay (`platforms/windows/src/overlay_logic.rs`).
final class PendingDots: NSView {
    /// The view box the dots are laid out in; the view is a scaled copy of it.
    static let viewBox = NSSize(width: 180, height: 110)
    /// The least line height the dots are sized for.
    static let minimumLine: CGFloat = 18

    private static let colors = [0x548BDF, 0x51B6DB, 0x49C5A6]
    private static let centers: [CGFloat] = [48, 90, 132]
    private static let baseline: CGFloat = 55
    private static let radius: CGFloat = 10
    private static let hop: CGFloat = 5
    private static let opacity: CGFloat = 0.48
    private static let period = 1.8
    private static let rise = 0.6
    private static let stagger = 0.2
    private static let frameInterval = 0.05

    private let started = ProcessInfo.processInfo.systemUptime

    override var isFlipped: Bool { true }

    /// Redraws until the view's window is hidden or gone.
    func startAnimating() {
        let timer = Timer(timeInterval: Self.frameInterval, repeats: true) { [weak self] timer in
            guard let self, self.window?.isVisible == true else { return timer.invalidate() }
            self.needsDisplay = true
        }
        RunLoop.main.add(timer, forMode: .common)
    }

    /// How far a dot is lifted, from 0 (at rest) to 1 (the top of the hop). Each dot rises for
    /// 0.6 s, falls for 0.6 s, and rests, every 1.8 s, 0.2 s after the previous one.
    static func lift(at elapsed: Double, dot: Int) -> CGFloat {
        var phase = (elapsed - Double(dot) * stagger).truncatingRemainder(dividingBy: period)
        if phase < 0 { phase += period }
        if phase < rise { return phase / rise }
        if phase < rise * 2 { return (rise * 2 - phase) / rise }
        return 0
    }

    override func draw(_ dirtyRect: NSRect) {
        let scale = bounds.height / Self.viewBox.height
        let radius = Self.radius * scale
        let elapsed = ProcessInfo.processInfo.systemUptime - started
        for (index, color) in Self.colors.enumerated() {
            NSColor(srgbRed: CGFloat(color >> 16) / 255, green: CGFloat((color >> 8) & 0xFF) / 255,
                    blue: CGFloat(color & 0xFF) / 255, alpha: Self.opacity).setFill()
            let x = Self.centers[index] * scale
            let y = (Self.baseline - Self.hop * Self.lift(at: elapsed, dot: index)) * scale
            NSBezierPath(ovalIn: NSRect(x: x - radius, y: y - radius,
                                        width: radius * 2, height: radius * 2)).fill()
        }
    }
}
