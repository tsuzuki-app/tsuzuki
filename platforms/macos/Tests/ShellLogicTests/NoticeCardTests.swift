import XCTest
@testable import ShellLogic

final class NoticeCardTests: XCTestCase {
    func testKindsKeepTheWindowsColorsAndIcons() {
        XCTAssertEqual(CardNotice.rateLimited.accent, 0x2563EB)
        XCTAssertEqual(CardNotice.rateLimited.symbol, "clock.fill")
        XCTAssertEqual(CardNotice.signInRequired.accent, 0xDC2626)
        XCTAssertEqual(CardNotice.signInRequired.symbol, "key.fill")
        XCTAssertEqual(CardNotice.creditsExhausted.symbol, "exclamationmark.triangle.fill")
        XCTAssertEqual(CardNotice.usageLimitReached.accent, 0xDC2626)
        XCTAssertEqual(CardNotice.apiKeyMissing.symbol, "key.fill")
        XCTAssertEqual(CardNotice.responseFiltered.accent, 0xD97706)
        XCTAssertEqual(CardNotice.noCandidate.accent, 0xD97706)
        XCTAssertEqual(CardNotice.requestTimedOut.symbol, "exclamationmark.triangle.fill")
    }

    func testTextKeysAreTheCoreLocaleKeys() {
        XCTAssertEqual(CardNotice.allCases.map(\.textKey), [
            "rateLimited", "creditsExhausted", "signInRequired", "usageLimitReached",
            "apiKeyMissing", "responseFiltered", "responseRefused", "responseStopped",
            "noCandidate", "requestTimedOut", "accessibilityNeeded",
        ])
    }

    func testDismissNeedsFiveSecondsAndTwoIdleSeconds() {
        XCTAssertFalse(NoticeCard.shouldDismiss(visibleSeconds: 4.9, idleSeconds: 10))
        XCTAssertFalse(NoticeCard.shouldDismiss(visibleSeconds: 9, idleSeconds: 1.9))
        XCTAssertTrue(NoticeCard.shouldDismiss(visibleSeconds: 5, idleSeconds: 2))
    }

    func testTitleIsTheFirstLine() {
        XCTAssertEqual(NoticeCard.splitTitle("A\nB").title, "A")
        XCTAssertEqual(NoticeCard.splitTitle("A\nB\nC").body, "B\nC")
        XCTAssertEqual(NoticeCard.splitTitle("Only").body, "")
    }

    func testCardSitsBelowTheIconOnItsDisplay() {
        let visible = CGRect(x: -1440, y: 80, width: 1440, height: 800)
        let anchor = CGRect(x: -620, y: 880, width: 40, height: 24)
        let origin = NoticeCard.origin(visibleFrame: visible, size: CGSize(width: 300, height: 70), anchor: anchor)
        XCTAssertEqual(origin, CGPoint(x: -750, y: 798))
    }

    func testCardStaysWithinTheVisibleAreaNearAnEdge() {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 800)
        let anchor = CGRect(x: 1370, y: 900, width: 40, height: 24)
        let origin = NoticeCard.origin(visibleFrame: visible, size: CGSize(width: 300, height: 70), anchor: anchor)
        XCTAssertEqual(origin, CGPoint(x: 1140, y: 798))
    }

    func testCardFallsBackToTheTopRightWithoutAnIconFrame() {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 800)
        let origin = NoticeCard.origin(visibleFrame: visible, size: CGSize(width: 300, height: 70), anchor: nil)
        XCTAssertEqual(origin, CGPoint(x: 1128, y: 798))
    }
    func testInvalidStatusItemGeometryFallsBackInsteadOfLowerLeft() {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 800)
        let size = CGSize(width: 300, height: 70)
        for anchor in [
            CGRect.zero,
            CGRect(x: 0, y: 0, width: 40, height: 24),
            CGRect(x: 100, y: 300, width: 40, height: 24),
            CGRect(x: -400, y: 880, width: 40, height: 24),
            CGRect(x: 100, y: 3000, width: 40, height: 24),
            CGRect.null, CGRect.infinite
        ] {
            XCTAssertFalse(NoticeCard.isMenuBarAnchor(anchor, visibleFrame: visible))
            XCTAssertEqual(NoticeCard.origin(visibleFrame: visible, size: size, anchor: anchor),
                           CGPoint(x: 1128, y: 798))
        }
    }

    func testFullScreenMenuBarCanOverlapVisibleFrame() {
        let visible = CGRect(x: -1440, y: -840, width: 1440, height: 900)
        let anchor = CGRect(x: -200, y: 30, width: 40, height: 30)
        XCTAssertTrue(NoticeCard.isMenuBarAnchor(anchor, visibleFrame: visible))
        XCTAssertEqual(NoticeCard.origin(visibleFrame: visible, size: CGSize(width: 300, height: 70), anchor: anchor),
                       CGPoint(x: -330, y: -52))
    }
}
