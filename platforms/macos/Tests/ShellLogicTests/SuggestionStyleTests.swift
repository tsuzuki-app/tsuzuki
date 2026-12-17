import XCTest
@testable import ShellLogic

final class SuggestionStyleTests: XCTestCase {
    func testLatinSampleUsesUTF16OffsetAndOnlyAdjacentPrintableASCII() {
        let run = "Hello world!"
        XCTAssertEqual(latinSample(in: "🙂" + run + "more", offset: 14), run)
        XCTAssertNil(latinSample(in: run + "\nshort", offset: 18))
        XCTAssertNil(latinSample(in: run + "日", offset: 13))
        XCTAssertNil(latinSample(in: run, offset: 13))
        XCTAssertEqual(latinSample(in: String(repeating: "a", count: 60), offset: 60)?.count, 48)
    }

    func testWebWidthUsesOnlyComparableSingleLineMeasurements() {
        let start = CGRect(x: 391, y: 384, width: 8, height: 19)
        let caret = CGRect(x: 621, y: 384, width: 0, height: 19)
        XCTAssertEqual(suggestionWidthScale(start: start, caret: caret, naturalWidth: 247.25),
                       230 / 247.25, accuracy: 0.0001)
        for width: CGFloat in [0, 100, 231, 400] {
            XCTAssertEqual(suggestionWidthScale(start: start, caret: caret, naturalWidth: width), 1)
        }
        XCTAssertEqual(suggestionWidthScale(start: start, caret: caret.offsetBy(dx: 0, dy: 20),
                                            naturalWidth: 247.25), 1)
    }

    func testReportedSizeIsUsedWhileItMatchesTheCaret() {
        // TextEdit: 28 pt Times New Roman on a 32 pt line.
        XCTAssertEqual(suggestionFontSize(reported: 28, naturalLineRatio: 1.15, caretHeight: 32), 28)
        XCTAssertEqual(suggestionFontSize(reported: 14, naturalLineRatio: 1.2, caretHeight: 20), 14)
    }

    func testZoomedEditorGetsASizeFittedToTheCaret() {
        XCTAssertEqual(suggestionFontSize(reported: 12, naturalLineRatio: 1.25, caretHeight: 30), 24)
        XCTAssertEqual(suggestionFontSize(reported: 24, naturalLineRatio: 1.25, caretHeight: 15), 12)
    }

    func testNoUsableSizeGetsASizeFittedToTheCaret() {
        for size: CGFloat? in [nil, 0, -1, .nan, 5000] {
            XCTAssertEqual(suggestionFontSize(reported: size, naturalLineRatio: 1.25, caretHeight: 20), 16)
        }
        // Large text is not capped.
        XCTAssertEqual(suggestionFontSize(reported: nil, naturalLineRatio: 1.25, caretHeight: 100), 80)
    }

    func testBoldIsReadFromTheFaceName() {
        XCTAssertTrue(FieldFont(name: ".SFNS-Bold").isBold)
        XCTAssertFalse(FieldFont(name: ".SFNS-Regular").isBold)
        XCTAssertFalse(FieldFont().isBold)
    }

    func testOnlySizeWithoutAFaceUsesWebMetrics() {
        XCTAssertTrue(FieldFont(size: 16).useWebFallback)
        XCTAssertFalse(FieldFont(name: ".SFNS-Regular", size: 16).useWebFallback)
        XCTAssertFalse(FieldFont(family: "Hiragino Sans", size: 12).useWebFallback)
        XCTAssertFalse(FieldFont(size: .nan).useWebFallback)
        XCTAssertFalse(FieldFont().useWebFallback)
    }

    func testLineSpacingExcludesLargeDocumentMargins() {
        let start = CGRect(x: 846, y: 442, width: 13, height: 15)
        XCTAssertEqual(suggestionLineStep(start: start, top: 440, lineHeight: 16), 20)
        XCTAssertEqual(suggestionLineStep(start: start, top: 420, lineHeight: 16), 16)
        XCTAssertEqual(suggestionLineStep(start: start, top: 442, lineHeight: 16), 16)
    }

    func testWrapRequiresAVisibleLineStartAndSpaceBelowTheCaret() {
        let caret = CGRect(x: 130, y: 20, width: 0, height: 18)
        func lines(x: CGFloat = 10, y: CGFloat = 20, bottom: CGFloat = 60) -> Int {
            suggestionLines(caret: caret, start: CGRect(x: x, y: y, width: 16, height: 18),
                            left: 10, bottom: bottom, lineHeight: 20)
        }
        XCTAssertEqual(lines(), 2)
        XCTAssertEqual(lines(bottom: 58), 1)
        XCTAssertEqual(lines(y: 0), 1)
        XCTAssertEqual(lines(x: 9), 1)
        XCTAssertEqual(lines(x: 140), 1)
    }
}
