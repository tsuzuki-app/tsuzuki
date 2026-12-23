import CoreGraphics
import Foundation

// The notification card's decisions, without AppKit so that they are tested on their own. The
// card shares the Windows shell's colors, timing, and text for provider notices.

/// The notices that get a card. Everything else stays in the icon's status and tooltip.
enum CardNotice: String, CaseIterable {
    case rateLimited, creditsExhausted, signInRequired, usageLimitReached
    case apiKeyMissing, responseFiltered, responseRefused, responseStopped
    case noCandidate, requestTimedOut, accessibilityNeeded

    /// The key of the card's text in the core's locale data (the first line is the title).
    var textKey: String { rawValue }

    /// The color of the band and the icon, as 0xRRGGBB.
    var accent: UInt32 {
        switch self {
        case .rateLimited: return 0x2563EB
        case .creditsExhausted, .usageLimitReached, .signInRequired, .apiKeyMissing: return 0xDC2626
        case .responseFiltered, .responseRefused, .responseStopped, .noCandidate, .requestTimedOut,
             .accessibilityNeeded:
            return 0xD97706
        }
    }

    /// The SF Symbol of the icon.
    var symbol: String {
        switch self {
        case .rateLimited: return "clock.fill"
        case .signInRequired, .apiKeyMissing: return "key.fill"
        case .creditsExhausted, .usageLimitReached, .responseFiltered, .responseRefused,
             .responseStopped, .noCandidate, .requestTimedOut, .accessibilityNeeded:
            return "exclamationmark.triangle.fill"
        }
    }
}

enum NoticeCard {
    /// How long a card stays at least, and how long the user must have been idle before it goes.
    static let minimumSeconds = 5.0
    static let idleSeconds = 2.0
    static let opacity = 0.75
    static let margin: CGFloat = 12
    static let maximumTextWidth: CGFloat = 440

    static func shouldDismiss(visibleSeconds: Double, idleSeconds idle: Double) -> Bool {
        visibleSeconds >= minimumSeconds && idle >= idleSeconds
    }

    /// The first line of a card's text (shown in bold) and the rest.
    static func splitTitle(_ text: String) -> (title: String, body: String) {
        guard let newline = text.firstIndex(of: "\n") else { return (text, "") }
        return (String(text[..<newline]), String(text[text.index(after: newline)...]))
    }

    /// A newly created, hidden, or moving status item can have a temporary zero or stale
    /// screen rectangle even if its window is visible. Trust only an actual menu-bar-sized
    /// rectangle near the top of the same display, in AppKit screen coordinates (y up).
    static func isMenuBarAnchor(_ anchor: CGRect, visibleFrame: CGRect) -> Bool {
        guard !anchor.isNull, !anchor.isInfinite,
              anchor.origin.x.isFinite, anchor.origin.y.isFinite,
              anchor.width.isFinite, anchor.height.isFinite,
              anchor.width > 0, anchor.height > 0, anchor.height <= 80,
              anchor.midX >= visibleFrame.minX, anchor.midX <= visibleFrame.maxX else { return false }
        // Allow the menu bar to overlap visibleFrame when it is shown over a full-screen
        // window, and to sit above it on a notched display.
        let tolerance = max(44, anchor.height + margin)
        return abs(anchor.minY - visibleFrame.maxY) <= tolerance
    }

    /// Centers the card below the icon and keeps it within the screen's visible area (y up).
    /// Without reliable icon geometry, places the card at the top right, never next to an
    /// invalid lower-left origin returned during startup.
    static func origin(visibleFrame: CGRect, size: CGSize, anchor: CGRect?) -> CGPoint {
        let anchor = anchor.flatMap { isMenuBarAnchor($0, visibleFrame: visibleFrame) ? $0 : nil }
        let right = visibleFrame.maxX - size.width
        let x = anchor.map { $0.midX - size.width / 2 } ?? (right - margin)
        let top = min(anchor?.minY ?? visibleFrame.maxY, visibleFrame.maxY)
        return CGPoint(x: max(visibleFrame.minX, min(x, right)),
                       y: max(visibleFrame.minY, top - margin - size.height))
    }

    /// Background, border and text colors (0xRRGGBB) for a light or dark appearance.
    static func palette(dark: Bool) -> (background: UInt32, border: UInt32, text: UInt32) {
        dark ? (0x2B2F36, 0x3D434B, 0xE8EAED) : (0xFFFFFF, 0xD8DDE3, 0x1F2328)
    }
}
