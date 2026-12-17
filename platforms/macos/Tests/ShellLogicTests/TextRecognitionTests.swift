import CoreGraphics
import CoreText
import XCTest
@testable import ShellLogic

final class TextRecognitionGeometryTests: XCTestCase {
    func testNormalizedRectBecomesPixelsFromTheTopLeftRoundedOutward() {
        // 10% to 30% across, and the band 20% to 40% up from the bottom, in a 200 x 100 image.
        let rect = pixelRect(fromNormalized: CGRect(x: 0.105, y: 0.2, width: 0.2, height: 0.2),
                             imageWidth: 200, imageHeight: 100)
        // x: 21 to 61; y: 100 - 40 = 60 to 100 - 20 = 80.
        XCTAssertEqual(rect, PixelRect(x: 21, y: 60, width: 40, height: 20))
        let fractional = pixelRect(fromNormalized: CGRect(x: 0.1013, y: 0.2011, width: 0.2, height: 0.2),
                                   imageWidth: 200, imageHeight: 100)
        // Outward: left 20.26 -> 20, right 60.26 -> 61, top 59.89 -> 59, bottom 79.89 -> 80.
        XCTAssertEqual(fractional, PixelRect(x: 20, y: 59, width: 41, height: 21))
    }

    func testRectIsClampedToTheImageAndEmptyOnesAreRefused() {
        XCTAssertEqual(pixelRect(fromNormalized: CGRect(x: -0.1, y: -0.1, width: 1.3, height: 1.3),
                                 imageWidth: 50, imageHeight: 40),
                       PixelRect(x: 0, y: 0, width: 50, height: 40))
        XCTAssertNil(pixelRect(fromNormalized: CGRect(x: 1.2, y: 0, width: 0.1, height: 0.1),
                               imageWidth: 50, imageHeight: 40))
        XCTAssertNil(pixelRect(fromNormalized: CGRect(x: 0.5, y: 0.5, width: 0, height: 0.1),
                               imageWidth: 50, imageHeight: 40))
        XCTAssertNil(pixelRect(fromNormalized: CGRect(x: .nan, y: 0, width: 0.1, height: 0.1),
                               imageWidth: 50, imageHeight: 40))
        XCTAssertNil(pixelRect(fromNormalized: CGRect(x: 0, y: 0, width: 0.1, height: 0.1),
                               imageWidth: 0, imageHeight: 40))
    }

    func testBoundingRectHoldsAllCorners() {
        let box = boundingRect(of: [CGPoint(x: 0.1, y: 0.2), CGPoint(x: 0.5, y: 0.25),
                                    CGPoint(x: 0.12, y: 0.4), CGPoint(x: 0.48, y: 0.45)])
        XCTAssertEqual(box.minX, 0.1, accuracy: 1e-9)
        XCTAssertEqual(box.maxX, 0.5, accuracy: 1e-9)
        XCTAssertEqual(box.minY, 0.2, accuracy: 1e-9)
        XCTAssertEqual(box.maxY, 0.45, accuracy: 1e-9)
    }

    func testTiltIsMeasuredInPixelsNotInFractions() {
        // Level in a 200 x 100 image.
        XCTAssertEqual(tiltDegrees(bottomLeft: CGPoint(x: 0.1, y: 0.3), bottomRight: CGPoint(x: 0.9, y: 0.3),
                                   imageWidth: 200, imageHeight: 100), 0, accuracy: 1e-9)
        // 80 pixels up over 160 across is about 26.6 degrees, not the 45 the fractions suggest.
        XCTAssertEqual(tiltDegrees(bottomLeft: CGPoint(x: 0.1, y: 0.1), bottomRight: CGPoint(x: 0.9, y: 0.9),
                                   imageWidth: 200, imageHeight: 100), 26.565, accuracy: 0.01)
    }

    func testWordsAreRunsBetweenWhitespace() {
        let text = "password:  hunter2\tnow"
        XCTAssertEqual(wordRanges(in: text).map { String(text[$0]) }, ["password:", "hunter2", "now"])
        // Japanese text has no spaces, so it is one word that covers the whole line.
        let japanese = "パスワードは秘密です"
        XCTAssertEqual(wordRanges(in: japanese).map { String(japanese[$0]) }, [japanese])
        XCTAssertTrue(wordRanges(in: " \t ").isEmpty)
    }
}

/// Runs Vision on an image drawn here, which works without a screen or a permission.
final class TextRecognizerTests: XCTestCase {
    private func render(_ lines: [(String, CGPoint)], width: Int = 900, height: Int = 300,
                        rotation: CGFloat = 0) -> CGImage {
        let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpaceCreateDeviceRGB(),
                                bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        context.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
        context.rotate(by: rotation)
        let font = CTFontCreateWithName("Helvetica" as CFString, 44, nil)
        for (text, point) in lines {
            let string = NSAttributedString(string: text, attributes: [
                kCTFontAttributeName as NSAttributedString.Key: font,
                kCTForegroundColorFromContextAttributeName as NSAttributedString.Key: true,
            ])
            context.setFillColor(CGColor(red: 0, green: 0, blue: 0, alpha: 1))
            context.textPosition = point
            CTLineDraw(CTLineCreateWithAttributedString(string), context)
        }
        return context.makeImage()!
    }

    func testReadsLinesAndWordsWithRectanglesInsideTheImage() throws {
        let image = render([("Hello world", CGPoint(x: 40, y: 200)),
                            ("api_key: sk-abcdef0123456789", CGPoint(x: 40, y: 100))])
        let recognition = try XCTUnwrap(TextRecognizer.recognize(image))
        let text = recognition.lines.map(\.text).joined(separator: "\n")
        XCTAssertTrue(text.contains("Hello"), text)
        XCTAssertTrue(text.contains("world"), text)
        XCTAssertEqual(recognition.textAngle, 0)
        let words = recognition.lines.flatMap(\.words)
        XCTAssertFalse(words.isEmpty)
        for word in words {
            XCTAssertGreaterThan(word.bounds.width, 0, word.text)
            XCTAssertGreaterThan(word.bounds.height, 0, word.text)
            XCTAssertGreaterThanOrEqual(word.bounds.x, 0)
            XCTAssertGreaterThanOrEqual(word.bounds.y, 0)
            XCTAssertLessThanOrEqual(Int(word.bounds.x + word.bounds.width), image.width)
            XCTAssertLessThanOrEqual(Int(word.bounds.y + word.bounds.height), image.height)
        }
        // "Hello" is drawn on the upper line (y = 200 up from the bottom of 300), so near the top.
        let hello = try XCTUnwrap(words.first { $0.text.contains("Hello") })
        XCTAssertLessThan(hello.bounds.y, 150)
        XCTAssertLessThan(hello.bounds.x, 120)
    }

    func testBlankImageHasNoLines() throws {
        let recognition = try XCTUnwrap(TextRecognizer.recognize(render([])))
        XCTAssertTrue(recognition.lines.isEmpty)
        XCTAssertEqual(recognition.textAngle, 0)
    }

    func testTiltedTextReportsItsAngle() throws {
        let image = render([("Rotated sample text", CGPoint(x: 60, y: 40))], rotation: 0.35)
        let recognition = try XCTUnwrap(TextRecognizer.recognize(image))
        if !recognition.lines.isEmpty {
            XCTAssertGreaterThan(recognition.textAngle, 5)
        }
    }
}

final class ScreenCaptureAskTests: XCTestCase {
    func testOnlyAWelcomedUserWhoWasNeverAskedIsAskedAtLaunch() {
        XCTAssertTrue(shouldRequestScreenCapture(welcomed: true, granted: false, asked: false))
        XCTAssertFalse(shouldRequestScreenCapture(welcomed: false, granted: false, asked: false))
        XCTAssertFalse(shouldRequestScreenCapture(welcomed: true, granted: true, asked: false))
        XCTAssertFalse(shouldRequestScreenCapture(welcomed: true, granted: false, asked: true))
    }

    func testAskedIsRemembered() {
        let suite = "org.tsuzuki.tests.screenasked"
        let defaults = UserDefaults(suiteName: suite)!
        defaults.removePersistentDomain(forName: suite)
        XCTAssertFalse(ScreenCaptureAsked.value(in: defaults))
        ScreenCaptureAsked.record(in: defaults)
        XCTAssertTrue(ScreenCaptureAsked.value(in: defaults))
    }
}
