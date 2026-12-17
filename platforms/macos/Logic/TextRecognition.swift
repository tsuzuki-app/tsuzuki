import CoreGraphics
import CoreText
import Foundation
import Vision

// Local OCR of the window image, with the Vision framework. The text never leaves the Mac here:
// the core decides from these lines whether the image shows sensitive text and covers it, using
// the rectangles below, which are in the pixels of the image that is sent.
//
// This file is kept apart from main.swift so that `swift test` can run it on a rendered image.

/// A rectangle in whole pixels from the image's top-left corner.
struct PixelRect: Equatable {
    var x: Int32
    var y: Int32
    var width: Int32
    var height: Int32
}

struct RecognizedWord: Equatable {
    var text: String
    /// Empty (zero size) when Vision gave no rectangle for the word, which the core takes as
    /// "cannot be blacked out".
    var bounds: PixelRect
}

struct RecognizedLine: Equatable {
    var text: String
    var words: [RecognizedWord]
}

struct Recognition: Equatable {
    var lines: [RecognizedLine]
    /// The largest tilt of any line, in degrees; 0 when the text is level.
    var textAngle: Float
}

/// Tilts below this many degrees are taken as level text. Vision reports up to about 0.6 degrees
/// for text that is level, and each rectangle is the box around the four corners it reports,
/// which holds the whole word at any small tilt; the core adds a margin besides.
let levelTextTolerance: Double = 2

/// The smallest whole-pixel rectangle that holds `rect`, given in fractions of the image with the
/// origin at the bottom-left as Vision does, clamped to the image. Rounding outward keeps every
/// part of the word inside, so that blacking it out covers it. Nil for an empty or non-finite one.
func pixelRect(fromNormalized rect: CGRect, imageWidth: Int, imageHeight: Int) -> PixelRect? {
    guard rect.origin.x.isFinite, rect.origin.y.isFinite, rect.width.isFinite, rect.height.isFinite,
          imageWidth > 0, imageHeight > 0 else { return nil }
    let width = Double(imageWidth), height = Double(imageHeight)
    let left = max(0, (Double(rect.minX) * width).rounded(.down))
    let right = min(width, (Double(rect.maxX) * width).rounded(.up))
    let top = max(0, ((1 - Double(rect.maxY)) * height).rounded(.down))
    let bottom = min(height, ((1 - Double(rect.minY)) * height).rounded(.up))
    guard right > left, bottom > top else { return nil }
    return PixelRect(x: Int32(left), y: Int32(top), width: Int32(right - left), height: Int32(bottom - top))
}

/// The box around four corners given in Vision's normalized coordinates.
func boundingRect(of corners: [CGPoint]) -> CGRect {
    guard let first = corners.first else { return .null }
    var minX = first.x, maxX = first.x, minY = first.y, maxY = first.y
    for corner in corners {
        minX = min(minX, corner.x); maxX = max(maxX, corner.x)
        minY = min(minY, corner.y); maxY = max(maxY, corner.y)
    }
    return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
}

/// The tilt of a line's baseline in degrees, from its bottom-left and bottom-right corners, which
/// Vision gives in a normalized space that is scaled to the image's aspect ratio here.
func tiltDegrees(bottomLeft: CGPoint, bottomRight: CGPoint, imageWidth: Int, imageHeight: Int) -> Double {
    let dx = Double(bottomRight.x - bottomLeft.x) * Double(imageWidth)
    let dy = Double(bottomRight.y - bottomLeft.y) * Double(imageHeight)
    guard dx.isFinite, dy.isFinite, dx != 0 || dy != 0 else { return 0 }
    return abs(atan2(dy, dx) * 180 / .pi)
}

/// The words of a line and their string ranges: runs separated by whitespace. A line with no
/// spaces (Japanese and Chinese text) is one word, so that covering it covers all of it.
func wordRanges(in text: String) -> [Range<String.Index>] {
    var ranges: [Range<String.Index>] = []
    var start: String.Index?
    var index = text.startIndex
    while index < text.endIndex {
        if text[index].isWhitespace {
            if let begin = start { ranges.append(begin..<index); start = nil }
        } else if start == nil {
            start = index
        }
        index = text.index(after: index)
    }
    if let begin = start { ranges.append(begin..<text.endIndex) }
    return ranges
}

enum TextRecognizer {
    /// Reads a small image once, so that Vision prepares its text model before the first window
    /// is captured. On a Mac that has never run it, this took 24 seconds, far past the capture's
    /// deadline; later runs take a fraction of a second. Blocks, so call it off the main thread.
    static func warmUp() {
        let context = CGContext(data: nil, width: 240, height: 64, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpaceCreateDeviceRGB(),
                                bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
        guard let context else { return }
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 240, height: 64))
        context.setFillColor(CGColor(gray: 0, alpha: 1))
        let font = CTFontCreateWithName("Helvetica" as CFString, 32, nil)
        let string = NSAttributedString(string: "Tsuzuki 続き", attributes: [
            kCTFontAttributeName as NSAttributedString.Key: font,
            kCTForegroundColorFromContextAttributeName as NSAttributedString.Key: true,
        ])
        context.textPosition = CGPoint(x: 10, y: 20)
        CTLineDraw(CTLineCreateWithAttributedString(string), context)
        if let image = context.makeImage() { _ = recognize(image) }
    }

    /// Reads the text of an image, or nil when Vision fails (the image is then not sent).
    static func recognize(_ image: CGImage) -> Recognition? {
        let width = image.width, height = image.height
        guard width > 0, height > 0 else { return nil }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        // Secrets are matched as typed, so no language model may "correct" them, and the
        // languages are found from the text itself rather than from the system's list.
        request.usesLanguageCorrection = false
        request.automaticallyDetectsLanguage = true
        request.minimumTextHeight = 0
        do {
            try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
        } catch {
            return nil
        }
        guard let observations = request.results else { return nil }

        var lines: [RecognizedLine] = []
        var angle: Double = 0
        for observation in observations {
            guard let candidate = observation.topCandidates(1).first else { continue }
            let text = candidate.string
            if text.allSatisfy(\.isWhitespace) { continue }
            let tilt = tiltDegrees(bottomLeft: observation.bottomLeft, bottomRight: observation.bottomRight,
                                   imageWidth: width, imageHeight: height)
            angle = max(angle, tilt)

            var words: [RecognizedWord] = []
            for range in wordRanges(in: text) {
                let word = String(text[range])
                var bounds = PixelRect(x: 0, y: 0, width: 0, height: 0)
                if let box = try? candidate.boundingBox(for: range),
                   let rect = pixelRect(
                       fromNormalized: boundingRect(of: [box.topLeft, box.topRight, box.bottomLeft, box.bottomRight]),
                       imageWidth: width, imageHeight: height) {
                    bounds = rect
                }
                words.append(RecognizedWord(text: word, bounds: bounds))
            }
            lines.append(RecognizedLine(text: text, words: words))
        }
        return Recognition(lines: lines, textAngle: angle < levelTextTolerance ? 0 : Float(angle))
    }
}
