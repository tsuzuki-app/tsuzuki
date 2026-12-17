import XCTest
@testable import ShellLogic

private final class FakeField: InsertionTarget {
    var isWebArea = false
    var text: String?
    /// Whether setting AXSelectedText reports success, and whether it changes the text.
    var setSucceeds = true
    var setChangesText = true
    var typeSucceeds = true
    private(set) var setCalls = 0
    private(set) var typed: [String] = []

    init(text: String?) { self.text = text }

    func value() -> String? { text }

    func setSelectedText(_ inserted: String) -> Bool {
        setCalls += 1
        if setSucceeds, setChangesText, let current = text { text = current + inserted }
        return setSucceeds
    }

    func type(_ inserted: String) -> Bool {
        typed.append(inserted)
        return typeSucceeds
    }
}

final class InsertTests: XCTestCase {
    func testNativeFieldTakesTheTextDirectly() {
        let field = FakeField(text: "Hello")
        XCTAssertTrue(insertText(" world", into: field))
        XCTAssertEqual(field.text, "Hello world")
        XCTAssertEqual(field.typed, [])
    }

    func testMailBodyIsTypedInto() {
        let field = FakeField(text: "")
        field.isWebArea = true
        XCTAssertTrue(insertText("Thanks", into: field))
        XCTAssertEqual(field.setCalls, 0)
        XCTAssertEqual(field.typed, ["Thanks"])
        field.typeSucceeds = false
        XCTAssertFalse(insertText("Thanks", into: field))
    }

    func testEditorThatKeepsItsTextIsTypedInto() {
        // The X composer in Safari reports success but keeps its text.
        let field = FakeField(text: "Hi")
        field.setChangesText = false
        XCTAssertTrue(insertText(" there", into: field))
        XCTAssertEqual(field.typed, [" there"])
    }

    func testRefusedSetIsTypedInto() {
        let field = FakeField(text: "Hi")
        field.setSucceeds = false
        XCTAssertTrue(insertText("!", into: field))
        XCTAssertEqual(field.typed, ["!"])
        field.typeSucceeds = false
        XCTAssertFalse(insertText("!", into: field))
    }

    func testFieldWithoutAValueTrustsTheSet() {
        let field = FakeField(text: nil)
        XCTAssertTrue(insertText("x", into: field))
        XCTAssertEqual(field.typed, [])
    }
}
