import XCTest
@testable import ShellLogic

final class StateLogTests: XCTestCase {
    private func temporaryPath() -> String {
        NSTemporaryDirectory() + "tsuzuki-state-\(UUID().uuidString).log"
    }

    private func entries(_ path: String) -> [String] {
        let text = (try? String(contentsOfFile: path, encoding: .utf8)) ?? ""
        // Each line starts with the time, which the tests leave out.
        return text.split(separator: "\n").map { String($0.drop { $0 != " " }.dropFirst()) }
    }

    func testNamesTheIconStates() {
        XCTAssertEqual(iconStateName(colors: [0x548BDF, 0x51B6DB, 0x49C5A6]), "active")
        XCTAssertEqual(iconStateName(colors: [0x8A8F98, 0x8A8F98, 0x8A8F98]), "gray")
        XCTAssertEqual(iconStateName(colors: [0xD4B000, 0xD4B000, 0xD4B000]), "paused")
        XCTAssertEqual(iconStateName(colors: [0xE34B4B, 0xE34B4B, 0xE34B4B]), "error")
    }

    func testOffWithoutAPath() {
        let log = StateLog(path: nil)
        XCTAssertFalse(log.isOn)
        log.write("pending", app: "a")
        XCTAssertFalse(StateLog(path: "").isOn)
    }

    func testSkipsARepeatedStateButNotARepeatedEvent() {
        let path = temporaryPath()
        defer { try? FileManager.default.removeItem(atPath: path) }
        let log = StateLog(path: path)
        log.write("no-field", app: "a", state: "field")
        log.write("icon waiting", app: "a", state: "icon")
        log.write("no-field", app: "a", state: "field")
        log.write("pending", app: "a")
        log.write("pending", app: "a")
        log.write("no-field", app: "b", state: "field")
        XCTAssertEqual(entries(path), [
            "a no-field", "a icon waiting", "a pending", "a pending", "b no-field",
        ])
    }

    func testOnlyTheOwnerCanReadTheFile() throws {
        let path = temporaryPath()
        defer { try? FileManager.default.removeItem(atPath: path) }
        StateLog(path: path).write("pending", app: nil)
        let attributes = try FileManager.default.attributesOfItem(atPath: path)
        XCTAssertEqual((attributes[.posixPermissions] as? NSNumber)?.intValue, 0o600)
        XCTAssertEqual(entries(path), ["- pending"])
    }
}
