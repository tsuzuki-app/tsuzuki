import XCTest
@testable import ShellLogic

final class KeyboardTapKeyTests: XCTestCase {
    private let tab: Int64 = 0x30
    private let demoTabMarker: Int64 = 0x5453_5442
    private let demoTextMarker: Int64 = 0x5453_5454

    func testDefaultBuildIgnoresDemoTabAndKeepsRegularTab() {
        XCTAssertNil(KeyboardTapKey(code: tab, marker: demoTabMarker, demoInputEnabled: false))
        XCTAssertEqual(KeyboardTapKey(code: tab, marker: 0, demoInputEnabled: false)?.isDemoTab, false)
    }

    func testDemoBuildRecognizesOnlyMarkedTabAndKeepsTheKeyPairsSeparate() {
        let regularTab = KeyboardTapKey(code: tab, marker: 0, demoInputEnabled: true)
        let demoTab = KeyboardTapKey(code: tab, marker: demoTabMarker, demoInputEnabled: true)
        XCTAssertEqual(demoTab?.isDemoTab, true)
        XCTAssertNotEqual(demoTab, regularTab)
        XCTAssertNil(KeyboardTapKey(code: 53, marker: demoTabMarker, demoInputEnabled: true))
        XCTAssertEqual(KeyboardTapKey(code: tab, marker: 0x5453_5A4B, demoInputEnabled: true), regularTab)
    }

    func testTaggedTextIsSeparateFromTabAndRequiresTheDemoBuild() {
        let regularText = KeyboardTapKey(code: 0, marker: 0, demoInputEnabled: false)
        let demoText = KeyboardTapKey(code: 0, marker: demoTextMarker, demoInputEnabled: true)
        XCTAssertEqual(regularText?.isDemoText, false)
        XCTAssertEqual(demoText?.isDemoText, true)
        XCTAssertEqual(demoText?.isDemoTab, false)
        XCTAssertNil(KeyboardTapKey(code: 0, marker: demoTextMarker, demoInputEnabled: false))
        XCTAssertNil(KeyboardTapKey(code: tab, marker: demoTextMarker, demoInputEnabled: true))
        XCTAssertNil(KeyboardTapKey(code: 0, marker: demoTabMarker, demoInputEnabled: true))
    }
}
