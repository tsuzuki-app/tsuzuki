import AppKit

/// The card that tells the user what they need to know: a request that was not sent, a limit
/// that was reached. A non-activating panel below the menu bar icon. A click closes it,
/// and it goes away by itself once it has been visible for 5 seconds and the
/// user has been idle for 2. The rules are in `Logic/NoticeCardLogic.swift`.
final class NoticeCardController {
    private var panel: NSPanel?
    private var shownAt: Date?
    private var timer: Timer?

    /// Shows `text` (first line in bold) for `notice`, replacing the card that is shown.
    func show(_ notice: CardNotice, text: String, anchor: NSStatusBarButton?) {
        close()
        let appearance = NSApp.effectiveAppearance
        let dark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        let view = CardView(notice: notice, text: text, dark: dark) { [weak self] in self?.close() }
        let size = view.fittingSize
        view.frame = NSRect(origin: .zero, size: size)
        var anchoredOrigin: CGPoint?
        if let anchor, let window = anchor.window, window.isVisible, let screen = window.screen {
            let anchorFrame = window.convertToScreen(anchor.convert(anchor.bounds, to: nil))
            if NoticeCard.isMenuBarAnchor(anchorFrame, visibleFrame: screen.visibleFrame) {
                anchoredOrigin = NoticeCard.origin(visibleFrame: screen.visibleFrame, size: size, anchor: anchorFrame)
            }
        }
        let origin: CGPoint
        if let anchoredOrigin {
            origin = anchoredOrigin
        } else {
            // In particular, the Accessibility notice can be shown before the status item's
            // screen coordinates settle. Use the active display instead of stale geometry.
            guard let screen = NSScreen.main ?? NSScreen.screens.first else { return }
            origin = NoticeCard.origin(visibleFrame: screen.visibleFrame, size: size, anchor: nil)
        }
        let window = NSPanel(contentRect: NSRect(origin: origin, size: size),
                             styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = true
        window.level = .floating
        window.alphaValue = NoticeCard.opacity
        window.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
        window.contentView = view
        window.orderFrontRegardless()
        panel = window
        shownAt = Date()
        timer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in self?.check() }
    }

    func close() {
        timer?.invalidate()
        timer = nil
        panel?.orderOut(nil)
        panel = nil
        shownAt = nil
    }

    private func check() {
        guard let shownAt else { return close() }
        let idle = [CGEventType.keyDown, .mouseMoved, .leftMouseDown, .rightMouseDown, .scrollWheel]
            .map { CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: $0) }
            .min() ?? 0
        if NoticeCard.shouldDismiss(visibleSeconds: Date().timeIntervalSince(shownAt), idleSeconds: idle) {
            close()
        }
    }
}

private func color(_ rgb: UInt32) -> NSColor {
    NSColor(srgbRed: CGFloat(rgb >> 16 & 0xFF) / 255, green: CGFloat(rgb >> 8 & 0xFF) / 255,
            blue: CGFloat(rgb & 0xFF) / 255, alpha: 1)
}

private final class CardView: NSView {
    private let onClick: () -> Void
    private let fill: NSColor
    private let border: NSColor
    private let accent: NSColor

    init(notice: CardNotice, text: String, dark: Bool, onClick: @escaping () -> Void) {
        self.onClick = onClick
        let palette = NoticeCard.palette(dark: dark)
        fill = color(palette.background)
        border = color(palette.border)
        accent = color(notice.accent)
        super.init(frame: .zero)
        let (titleText, bodyText) = NoticeCard.splitTitle(text)
        let title = NSTextField(wrappingLabelWithString: titleText)
        title.font = .boldSystemFont(ofSize: 13)
        title.textColor = color(palette.text)
        title.preferredMaxLayoutWidth = NoticeCard.maximumTextWidth
        var labels: [NSView] = [title]
        if !bodyText.isEmpty {
            let body = NSTextField(wrappingLabelWithString: bodyText)
            body.font = .systemFont(ofSize: 12)
            body.textColor = color(palette.text)
            body.preferredMaxLayoutWidth = NoticeCard.maximumTextWidth
            labels.append(body)
        }
        let stack = NSStackView(views: labels)
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 2
        let icon = NSImageView()
        if let image = NSImage(systemSymbolName: notice.symbol, accessibilityDescription: nil) {
            icon.image = image.withSymbolConfiguration(.init(pointSize: 18, weight: .regular))
            icon.contentTintColor = accent
        }
        icon.setContentHuggingPriority(.required, for: .horizontal)
        let row = NSStackView(views: [icon, stack])
        row.orientation = .horizontal
        row.alignment = .centerY
        row.spacing = 10
        row.edgeInsets = NSEdgeInsets(top: 10, left: 16, bottom: 10, right: 14)
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: leadingAnchor),
            row.trailingAnchor.constraint(equalTo: trailingAnchor),
            row.topAnchor.constraint(equalTo: topAnchor),
            row.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    required init?(coder: NSCoder) { nil }

    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseUp(with event: NSEvent) { onClick() }
    override func rightMouseUp(with event: NSEvent) { onClick() }

    override func draw(_ dirtyRect: NSRect) {
        let shape = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 8, yRadius: 8)
        fill.setFill()
        shape.fill()
        NSGraphicsContext.saveGraphicsState()
        shape.addClip()
        accent.setFill()
        NSRect(x: 0, y: 0, width: 4, height: bounds.height).fill()
        NSGraphicsContext.restoreGraphicsState()
        border.setStroke()
        shape.lineWidth = 1
        shape.stroke()
    }
}
