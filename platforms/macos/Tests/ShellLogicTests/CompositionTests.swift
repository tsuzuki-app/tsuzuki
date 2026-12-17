import XCTest
@testable import ShellLogic

/// Composition judged from keys, for fields that do not report marked text: Mail's message body,
/// Chromium, Pages and Keynote. Elements are named by strings here.
final class CompositionTests: XCTestCase {
    private var tracker = CompositionTracker<String>(same: ==)
    /// The text each field holds now.
    private var texts: [String: String] = [:]
    private var focused = "mail"
    private var marked: [String: MarkedText] = ["mail": .unknown, "chrome": .unknown, "textedit": .none]

    private func type(_ character: Character, key: Int64 = 0, imeOn: Bool = true, command: Bool = false,
                      byTsuzuki: Bool = false) {
        let press = KeyPress(keyCode: key, typedByTsuzuki: byTsuzuki, commandOrControl: command,
                             firstUnit: String(character).utf16.first)
        tracker.keyDown(press, inputMethodActive: { imeOn }) { [self] in
            (focused, marked[focused] ?? .unknown, { self.texts[self.focused] })
        }
    }

    private func press(key: Int64) {
        tracker.keyDown(KeyPress(keyCode: key), inputMethodActive: { true }) { [self] in
            (focused, marked[focused] ?? .unknown, { self.texts[self.focused] })
        }
    }

    /// What `snapshot()` asks before reading the field.
    private func blocked(_ element: String? = nil, imeOn: Bool = true) -> Bool {
        let element = element ?? focused
        return tracker.blocksCompletion(inputMethodActive: imeOn, element: element,
                                        marked: { self.marked[element] ?? .unknown },
                                        text: { self.texts[element] })
    }

    func testMailBodyWaitsWhileComposingAndCompletesAfterReturn() {
        texts["mail"] = "Hello "
        XCTAssertFalse(blocked())
        type("k")
        XCTAssertTrue(blocked(), "the key may not have reached Mail yet")
        texts["mail"] = "Hello k"
        XCTAssertTrue(blocked())
        texts["mail"] = "Hello か"
        XCTAssertTrue(blocked())
        texts["mail"] = "Hello 書"
        XCTAssertTrue(blocked())
        press(key: 36) // Return commits.
        XCTAssertFalse(blocked())
        XCTAssertNil(tracker.state)
    }

    func testKeypadEnterCommits() {
        texts["mail"] = ""
        type("a")
        texts["mail"] = "あ"
        XCTAssertTrue(blocked())
        press(key: 76)
        XCTAssertFalse(blocked())
    }

    func testCancelledCompositionEnds() {
        texts["mail"] = "Hi"
        type("k")
        texts["mail"] = "Hik"
        XCTAssertTrue(blocked())
        // Esc or Backspace took the text back to what it was.
        texts["mail"] = "Hi"
        XCTAssertFalse(blocked())
        XCTAssertNil(tracker.state)
    }

    func testUnchangedTextAloneEndsNothing() {
        texts["chrome"] = "abc"
        focused = "chrome"
        type("k")
        for _ in 0..<5 { XCTAssertTrue(blocked()) }
    }

    func testEmptiedFieldEnds() {
        texts["mail"] = "abc"
        type("k")
        texts["mail"] = ""
        XCTAssertFalse(blocked())
    }

    func testAnotherFieldEnds() {
        texts["mail"] = ""
        type("k")
        XCTAssertTrue(blocked("mail"))
        focused = "chrome"
        XCTAssertFalse(blocked("chrome"))
        XCTAssertNil(tracker.state)
    }

    func testClickEnds() {
        texts["mail"] = ""
        type("k")
        tracker.reset()
        XCTAssertFalse(blocked())
    }

    func testKeyboardLayoutEnds() {
        texts["mail"] = ""
        type("k")
        XCTAssertFalse(blocked(imeOn: false))
        XCTAssertNil(tracker.state)
        XCTAssertFalse(blocked())
    }

    func testKeysThatTypeNothingStartNothing() {
        texts["mail"] = ""
        type(" ")
        type("\u{8}")       // Backspace
        type("\u{1B}")      // Esc
        type("\t")
        XCTAssertNil(tracker.state)
        press(key: 123)     // An arrow key types no character here.
        XCTAssertNil(tracker.state)
    }

    func testShortcutsAndTsuzukisOwnTypingStartNothing() {
        texts["mail"] = ""
        type("v", command: true)
        type("a", byTsuzuki: true)
        XCTAssertNil(tracker.state)
    }

    func testTsuzukisOwnTypingDoesNotEndAComposition() {
        texts["mail"] = ""
        type("k")
        tracker.keyDown(KeyPress(keyCode: 36, typedByTsuzuki: true), inputMethodActive: { true }) { nil }
        XCTAssertNotNil(tracker.state)
    }

    func testNothingStartsWithoutAnInputMethod() {
        texts["mail"] = ""
        type("k", imeOn: false)
        XCTAssertNil(tracker.state)
        XCTAssertFalse(blocked())
    }

    func testFieldsThatReportMarkedTextAreNotTracked() {
        focused = "textedit"
        texts["textedit"] = ""
        type("k")
        XCTAssertNil(tracker.state)
        XCTAssertFalse(blocked())
        marked["textedit"] = .composing
        XCTAssertTrue(blocked())
    }

    func testMarkedTextIsNotReadWithoutAnInputMethod() {
        var tracker = CompositionTracker<String>(same: ==)
        XCTAssertFalse(tracker.blocksCompletion(inputMethodActive: false, element: "x",
                                                marked: { XCTFail("read"); return .composing },
                                                text: { XCTFail("read"); return nil }))
    }

    func testFirstKeyKeepsTheTextBeforeIt() {
        texts["mail"] = "Dear "
        type("k")
        XCTAssertEqual(tracker.state?.base, "Dear ")
        texts["mail"] = "Dear k"
        type("a") // A second key leaves the base alone.
        XCTAssertEqual(tracker.state?.base, "Dear ")
    }
}

final class MarkedTextTests: XCTestCase {
    func testWebAreaIsUnknownWithoutReading() {
        // Mail's message body lists the attribute but never answers it.
        XCTAssertEqual(judgeMarkedText(role: "AXWebArea") { XCTFail("read"); return .range(length: 0) }, .unknown)
    }

    func testReadings() {
        XCTAssertEqual(judgeMarkedText(role: "AXTextArea") { .range(length: 0) }, .none)
        XCTAssertEqual(judgeMarkedText(role: "AXTextArea") { .range(length: 2) }, .composing)
        XCTAssertEqual(judgeMarkedText(role: "AXTextArea") { .notARange }, .unknown)
        // Safari: listed, no value while nothing is composed.
        XCTAssertEqual(judgeMarkedText(role: "AXTextField") { .noValue(listed: true) }, .none)
        // Chromium, Pages, Keynote: not listed.
        XCTAssertEqual(judgeMarkedText(role: "AXTextArea") { .noValue(listed: false) }, .unknown)
        XCTAssertEqual(judgeMarkedText(role: "AXTextArea") { .failed }, .unknown)
    }

    func testInputSources() {
        XCTAssertFalse(inputSourceComposes(isKeyboardLayout: true, sourceID: "com.apple.keylayout.ABC"))
        XCTAssertTrue(inputSourceComposes(isKeyboardLayout: false,
                                          sourceID: "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese"))
        XCTAssertFalse(inputSourceComposes(isKeyboardLayout: false,
                                           sourceID: "com.apple.inputmethod.Kotoeri.RomajiTyping.Roman"))
        XCTAssertTrue(inputSourceComposes(isKeyboardLayout: false,
                                          sourceID: "com.apple.inputmethod.VietnameseIM.VietnameseTelex"))
        XCTAssertTrue(inputSourceComposes(isKeyboardLayout: false, sourceID: nil))
    }
}
