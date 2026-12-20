import CoreGraphics
import XCTest
@testable import ShellLogic

final class TextTests: XCTestCase {
    func testSplitCountsUTF16() {
        let (before, after) = splitAtCaret("a😀b", offset: 3)
        XCTAssertEqual(before, "a😀")
        XCTAssertEqual(after, "b")
        XCTAssertEqual(splitAtCaret("日本語", offset: 0).after, "日本語")
        XCTAssertEqual(splitAtCaret("日本語", offset: 3).before, "日本語")
    }

    func testAfterIsCutOneUnitPastWhatTheEngineReads() {
        let text = String(repeating: "x", count: 10) + String(repeating: "y", count: 3000)
        let (before, after) = splitAtCaret(text, offset: 10)
        XCTAssertEqual(before.count, 10)
        XCTAssertEqual(after.utf16.count, 2001)
    }

    func testUnitBefore() {
        XCTAssertNil(unit(before: 0, in: "abc"))
        XCTAssertEqual(unit(before: 1, in: "abc"), UInt16(UInt8(ascii: "a")))
        XCTAssertEqual(unit(before: 2, in: "a\nb"), 0x0A)
    }

    func testOffsetsAgreeWithoutRunsOfBreaks() {
        XCTAssertEqual(valueOffset(text: "a\nb", selection: 2) { XCTFail("read"); return nil }, 2)
    }

    func testCaretLineScanValidatesBounds() throws {
        XCTAssertEqual(try caretLineScan(start: 3), 3..<1003)
        XCTAssertThrowsError(try caretLineScan(start: -1))
        XCTAssertThrowsError(try caretLineScan(start: Int.max))
    }

    func testCaretLineEndValidatesRanges() throws {
        XCTAssertEqual(try caretLineEnd(location: 4, length: 2), 6)
        XCTAssertEqual(try caretLineEnd(location: 4, length: 0), 4)
        XCTAssertThrowsError(try caretLineEnd(location: -1, length: 1))
        XCTAssertThrowsError(try caretLineEnd(location: 4, length: -1))
        XCTAssertThrowsError(try caretLineEnd(location: Int.max, length: 1))
    }

    func testOffsetLookupPropagatesInvalidCaretMetadata() {
        XCTAssertThrowsError(try valueOffset(text: "a\n\nb", selection: 2) {
            throw CaretMetadataError.invalid
        })
    }

    func testSafariExtraParagraphBreaks() {
        // AXValue "a\n\nb" where selections see "a\nb": the run holds one extra break.
        let text = "a\n\nb"
        let mapped = (0...3).map { selection in valueOffset(text: text, selection: selection) { 3 } }
        XCTAssertEqual(mapped, [0, 1, 3, 4])
    }

    func testTwoRunsEachHoldOneExtraBreak() {
        // Selections see "a\nb\nc" (5 offsets); AXValue has 7 units.
        let text = "a\n\nb\n\nc"
        let mapped = (0...5).map { selection in valueOffset(text: text, selection: selection) { 5 } }
        XCTAssertEqual(mapped, [0, 1, 3, 4, 6, 7])
    }

    func testRunsThatAreRealBlankLinesAreLeftAlone() {
        // The line ranges cover every unit, so the breaks are all real.
        XCTAssertEqual(valueOffset(text: "a\n\nb", selection: 2) { 4 }, 2)
        XCTAssertEqual(valueOffset(text: "a\n\nb", selection: 2) { nil }, 2)
        XCTAssertEqual(valueOffset(text: "a\n\nb", selection: 2) { 0 }, 2)
    }
}

final class ValueFieldCaretTests: XCTestCase {
    private func bounds(previous: CGRect? = nil, collapsed: CGRect? = nil, first: CGRect? = nil,
                        top: CGFloat? = nil) -> CaretBounds {
        CaretBounds(previousCharacter: { previous }, collapsed: { collapsed },
                    firstCharacter: { first }, fieldTop: { top })
    }

    func testTrailingEdgeOfThePreviousCharacter() {
        let caret = valueFieldCaret(previous: UInt16(UInt8(ascii: "a")), bounds: CaretBounds(
            previousCharacter: { CGRect(x: 10, y: 100, width: 8, height: 16) },
            collapsed: { XCTFail("read"); return nil }, firstCharacter: { nil }, fieldTop: { nil }))
        XCTAssertEqual(caret, CGRect(x: 18, y: 100, width: 0, height: 16))
    }

    func testCollapsedRangeWhenThePreviousCharacterHasNoWidth() {
        let caret = valueFieldCaret(previous: UInt16(UInt8(ascii: "a")), bounds: bounds(
            previous: CGRect(x: 10, y: 100, width: 0, height: 16), collapsed: CGRect(x: 30, y: 100, width: 0, height: 16)))
        XCTAssertEqual(caret, CGRect(x: 30, y: 100, width: 0, height: 16))
    }

    func testAfterALineBreakTheCaretIsBelowTheBreak() {
        // TextEdit puts the zero-length range at the end one line above the caret.
        let caret = valueFieldCaret(previous: 0x0A, bounds: bounds(
            previous: CGRect(x: 50, y: 80, width: 8, height: 16),
            collapsed: CGRect(x: 0, y: 80, width: 0, height: 16),
            first: CGRect(x: 5, y: 60, width: 8, height: 16)))
        XCTAssertEqual(caret, CGRect(x: 0, y: 96, width: 0, height: 16))
    }

    func testSafariEmptyLineStartsWhereTheTextDoes() {
        let caret = valueFieldCaret(previous: 0x0D, bounds: bounds(
            previous: nil, collapsed: CGRect(x: 300, y: 120, width: 0, height: 16),
            first: CGRect(x: 5, y: 100, width: 8, height: 16)))
        XCTAssertEqual(caret, CGRect(x: 5, y: 120, width: 0, height: 16))
    }

    func testEmptyFieldCaretIsNotAboveTheField() {
        let caret = valueFieldCaret(previous: nil, bounds: bounds(
            collapsed: CGRect(x: 10, y: 40, width: 0, height: 16), top: 50))
        XCTAssertEqual(caret, CGRect(x: 10, y: 56, width: 0, height: 16))
        let inside = valueFieldCaret(previous: nil, bounds: bounds(
            collapsed: CGRect(x: 10, y: 60, width: 0, height: 16), top: 50))
        XCTAssertEqual(inside, CGRect(x: 10, y: 60, width: 0, height: 16))
    }

    func testNoUsableBounds() {
        XCTAssertNil(valueFieldCaret(previous: UInt16(UInt8(ascii: "a")), bounds: bounds()))
        XCTAssertNil(valueFieldCaret(previous: nil, bounds: bounds(collapsed: CGRect(x: 1, y: 1, width: 0, height: 0))))
    }

    func testTextMarkerUsesTheExactCollapsedPositionAtABlockBoundary() {
        let caret = textMarkerCaret(collapsed: CGRect(x: 40, y: 220, width: 1, height: 20)) {
            XCTFail("A neighboring character could be on another line")
            return nil
        }
        XCTAssertEqual(caret, CGRect(x: 40, y: 220, width: 0, height: 20))
    }

    func testTextMarkerUsesACharacterWhenTheCollapsedRectIsEmpty() {
        let empty = CGRect(x: 0, y: 956, width: 0, height: 0)
        let caret = textMarkerCaret(collapsed: empty) { CGRect(x: 862, y: 297, width: 5, height: 20) }
        XCTAssertEqual(caret, CGRect(x: 867, y: 297, width: 0, height: 20))
        XCTAssertNil(textMarkerCaret(collapsed: empty) { nil })
    }
}

/// A web area answered through text markers, as Mail's message body is. Markers are UTF-16
/// offsets. Each line is 20 points tall from y = 100; each unit is 8 points wide from x = 10.
private struct FakeWebArea: TextMarkerReader {
    var text: String
    var selection: (start: Int, end: Int)?
    var editable = true
    var hasMarkers = true

    var units: [UInt16] { Array(text.utf16) }
    var startMarker: Int? { hasMarkers ? 0 : nil }
    var endMarker: Int? { hasMarkers ? units.count : nil }
    var selectedMarkers: (start: Int, end: Int)? { selection }

    func string(from: Int, to: Int) -> String? {
        let (a, b) = (min(from, to), max(from, to))
        guard a >= 0, b <= units.count else { return nil }
        return String(decoding: units[a..<b], as: UTF16.self)
    }

    private func position(_ offset: Int) -> (line: Int, column: Int) {
        let head = units[..<offset]
        let line = head.filter { $0 == 0x0A }.count
        let column = offset - (head.lastIndex(of: 0x0A).map { $0 + 1 } ?? 0)
        return (line, column)
    }

    func bounds(from: Int, to: Int) -> CGRect? {
        let (a, b) = (min(from, to), max(from, to))
        let start = position(a)
        // A line break is drawn as nothing wide at the end of its line.
        let width = (a..<b).contains { units[$0] == 0x0A } ? 0 : CGFloat(b - a) * 8
        return CGRect(x: 10 + CGFloat(start.column) * 8, y: 100 + CGFloat(start.line) * 20, width: width, height: 16)
    }

    func marker(before: Int) -> Int? { before > 0 ? before - 1 : nil }
    func isEditable(at: Int) -> Bool { editable }
}

final class WebAreaTests: XCTestCase {
    func testMailBodyCaretInTheMiddleOfALine() {
        let mail = FakeWebArea(text: "Hello\nWorld", selection: (8, 8))
        let reading = readWebArea(mail)
        XCTAssertEqual(reading?.text, "Hello\nWorld")
        XCTAssertEqual(reading?.offset, 8)
        // After "Wo" on the second line.
        XCTAssertEqual(reading?.caret, CGRect(x: 26, y: 120, width: 0, height: 16))
    }

    func testCaretAtTheEnd() {
        let reading = readWebArea(FakeWebArea(text: "Dear team,", selection: (10, 10)))
        XCTAssertEqual(reading?.offset, 10)
        XCTAssertEqual(reading?.caret, CGRect(x: 90, y: 100, width: 0, height: 16))
    }

    func testAfterALineBreakTheCollapsedSelectionIsTheCaret() {
        let reading = readWebArea(FakeWebArea(text: "Hi\n", selection: (3, 3)))
        XCTAssertEqual(reading?.offset, 3)
        XCTAssertEqual(reading?.caret, CGRect(x: 10, y: 120, width: 0, height: 16))
    }

    func testEmptyBody() {
        let reading = readWebArea(FakeWebArea(text: "", selection: (0, 0)))
        XCTAssertEqual(reading, FieldReading(text: "", offset: 0, caret: CGRect(x: 10, y: 100, width: 0, height: 16)))
    }

    func testOffsetCountsUTF16() {
        let reading = readWebArea(FakeWebArea(text: "😀あ", selection: (3, 3)))
        XCTAssertEqual(reading?.offset, 3)
        XCTAssertEqual(splitAtCaret(reading!.text, offset: reading!.offset).before, "😀あ")
    }

    func testASelectionIsNoCaret() {
        XCTAssertNil(readWebArea(FakeWebArea(text: "Hello", selection: (1, 3))))
    }

    func testReadOnlyPagesAreNotFields() {
        // Mail's message viewer, and any page that is not being edited.
        XCTAssertNil(readWebArea(FakeWebArea(text: "Hello", selection: (5, 5), editable: false)))
    }

    func testMissingMarkers() {
        XCTAssertNil(readWebArea(FakeWebArea(text: "Hello", selection: nil)))
        XCTAssertNil(readWebArea(FakeWebArea(text: "Hello", selection: (5, 5), hasMarkers: false)))
    }

    func testTooLong() {
        let long = String(repeating: "a", count: 20_001)
        XCTAssertNil(readWebArea(FakeWebArea(text: long, selection: (0, 0))))
    }

    func testWholeText() {
        XCTAssertEqual(FakeWebArea(text: "Hello\nWorld", selection: nil).wholeText, "Hello\nWorld")
        XCTAssertNil(FakeWebArea(text: "x", selection: nil, hasMarkers: false).wholeText)
    }

    func testEditableForTheMenuBarEvenWithASelection() {
        XCTAssertTrue(webAreaEditable(FakeWebArea(text: "Hello", selection: (1, 3))))
        XCTAssertFalse(webAreaEditable(FakeWebArea(text: "Hello", selection: (1, 1), editable: false)))
        XCTAssertFalse(webAreaEditable(FakeWebArea(text: "Hello", selection: nil)))
    }

    func testCharacterRectFallsBackToTheTextLeafWhenTheFieldAnswersEmpty() {
        let leaf = CGRect(x: 401, y: 815, width: 6, height: 18)
        let empty = CGRect(x: 0, y: 956, width: 0, height: 0)
        XCTAssertEqual(characterRect(direct: empty, leaf: { leaf }), leaf)
        XCTAssertEqual(characterRect(direct: nil, leaf: { leaf }), leaf)
        XCTAssertEqual(characterRect(direct: empty, leaf: { nil }), empty)
    }

    func testCharacterRectKeepsTheDirectAnswerWithoutAskingTheLeaf() {
        let direct = CGRect(x: 10, y: 20, width: 5, height: 14)
        XCTAssertEqual(characterRect(direct: direct, leaf: { XCTFail("leaf asked"); return nil }), direct)
    }
}

final class PointerMovementTests: XCTestCase {
    func testJitterIsIgnored() {
        XCTAssertFalse(pointerMovedFar(from: (100, 100), to: (101, 99)))
        XCTAssertFalse(pointerMovedFar(from: (100, 100), to: (110, 110)))
    }

    func testMotionInAnyDirectionCounts() {
        XCTAssertTrue(pointerMovedFar(from: (100, 100), to: (116, 100)))
        XCTAssertTrue(pointerMovedFar(from: (100, 100), to: (100, 84)))
        XCTAssertTrue(pointerMovedFar(from: (-100, 100), to: (-112, 112)))
        XCTAssertTrue(pointerMovedFar(from: (0, 0), to: (5000, -5000)))
    }
}

final class TrailingEmptyLineTests: XCTestCase {
    func testOffsetBeforeTheLastBreakCanBeCorrectedWithMarkerEvidence() {
        XCTAssertEqual(trailingEmptyLine(text: "word\n", offset: 4)?.offset, 5)
        XCTAssertEqual(trailingEmptyLine(text: "word\u{2028}", offset: 5)?.offset, 5)
        XCTAssertEqual(trailingEmptyLine(text: "word\n", offset: 5)?.placeholder, false)
        XCTAssertNil(trailingEmptyLine(text: "word\nnext", offset: 5))
    }

    func testNativeSoftBreakUsesTheNextRowWithinTheEditor() {
        let first = CGRect(x: 812, y: 631, width: 10, height: 16)
        let separator = CGRect(x: 893, y: 631, width: 0, height: 16)
        let field = CGRect(x: 808, y: 627, width: 359, height: 76)
        XCTAssertEqual(nativeSoftLineCaret(first: first, separator: separator, field: field),
                       CGRect(x: 812, y: 647, width: 0, height: 16))
        XCTAssertNil(nativeSoftLineCaret(first: first.offsetBy(dx: 60, dy: 0),
                                         separator: separator, field: field))
        XCTAssertNil(nativeSoftLineCaret(first: first, separator: separator,
                                         field: CGRect(x: 808, y: 627, width: 359, height: 25)))
    }

    func testOnlyTheEmptyLinePlaceholderIsRecognized() {
        let line = trailingEmptyLine(text: "word\n\u{FEFF}\n", offset: 5)
        XCTAssertEqual(line?.offset, 5)
        XCTAssertEqual(line?.placeholder, true)
        XCTAssertNil(trailingEmptyLine(text: "word\u{FEFF}\n", offset: 4))
        XCTAssertNil(trailingEmptyLine(text: "word\n\u{FEFF}next", offset: 5))
    }
}

final class PointerWatchTests: XCTestCase {
    func testLeavingLastsUntilTheNextKey() {
        var watch = PointerWatch()
        watch.typed(at: (100, 100))
        XCTAssertFalse(watch.moved(to: (105, 100)))
        XCTAssertFalse(watch.isAway)
        XCTAssertTrue(watch.moved(to: (140, 100)))
        XCTAssertFalse(watch.moved(to: (100, 100)))
        XCTAssertTrue(watch.isAway)
        watch.typed(at: (100, 100))
        XCTAssertFalse(watch.isAway)
    }

    func testClickOrWheelLeaves() {
        var watch = PointerWatch()
        watch.left()
        XCTAssertTrue(watch.isAway)
    }
}
