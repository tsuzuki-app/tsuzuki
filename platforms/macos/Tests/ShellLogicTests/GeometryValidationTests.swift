import CoreGraphics
import XCTest
@testable import ShellLogic

final class GeometryValidationTests: XCTestCase {
    func testCaretAcceptsNegativeDisplayCoordinatesAndZeroWidth() {
        XCTAssertEqual(checkedCaretSnapshotRect(CGRect(x: -118.7, y: 25.2, width: 0, height: 18.6)),
                       CaretSnapshotRect(x: -119, y: 25, width: 0, height: 19))
    }

    func testCaretRejectsUnusableComponentsAndEdges() {
        let invalid: [CGRect] = [
            .null, .infinite,
            CGRect(x: CGFloat.nan, y: 20, width: 0, height: 18),
            CGRect(x: 0, y: 20, width: 0, height: CGFloat.infinity),
            CGRect(x: CGFloat(Int32.max) + 1, y: 20, width: 0, height: 18),
            CGRect(x: CGFloat(Int32.max), y: 20, width: 1, height: 18),
            CGRect(x: 0, y: 20, width: 0, height: 0)
        ]
        for rect in invalid { XCTAssertNil(checkedCaretSnapshotRect(rect)) }
    }

    func testCaptureAllowsOrdinaryFramesAndSmallGuide() {
        let normal = checkedCaptureDimensions(width: 3840, height: 2160)
        XCTAssertEqual(normal?.width, 3840)
        XCTAssertEqual(normal?.height, 2160)
        let guide = checkedCaptureDimensions(width: 64, height: 8, minimumHeight: 16)
        XCTAssertEqual(guide?.height, 16)
    }

    func testCaptureSkipsInvalidOrOversizedFullFrame() {
        XCTAssertNil(checkedCaptureDimensions(width: .nan, height: 800))
        XCTAssertNil(checkedCaptureDimensions(width: 800, height: .infinity))
        XCTAssertNil(checkedCaptureDimensions(width: 0, height: 800))
        XCTAssertNil(checkedCaptureDimensions(width: 5000, height: 800))
        XCTAssertNil(checkedCaptureDimensions(width: 4096, height: 4096))
    }
}
