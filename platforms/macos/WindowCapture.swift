import AppKit
import ApplicationServices
import ScreenCaptureKit

/// Captures the window that holds the input field, as the JPEG the core sends with a prediction,
/// and reads its text with the Vision framework on this Mac.
///
/// The core does not send an image without OCR results, because it cannot tell whether the image
/// shows sensitive text. It blacks out what its filter finds, from the rectangles that the OCR
/// returns for the pixels of this same image, and sends nothing when it cannot cover the text.
/// Nothing is captured without the Screen Recording permission.
enum WindowCapture {
    /// The longer side of the sent image, in pixels, as on Windows.
    static let maxSide: CGFloat = 1280
    static let jpegQuality: CGFloat = 0.8
    static let timeout: DispatchTimeInterval = .seconds(4)

    /// A captured image and what OCR read in it; `ocr` is nil when OCR failed, so that the core
    /// does not send the image.
    struct Image {
        let jpeg: Data
        let ocr: Recognition?
    }

    /// What to capture, read from the accessibility tree: the field's window, and the page area
    /// when the field is in a web page, so browser toolbars and tabs stay out of the image.
    struct Target {
        let pid: pid_t
        /// In global screen points from the top-left corner, as accessibility reports them.
        let window: CGRect
        let crop: CGRect?
    }

    static func target(of field: AXUIElement, needsPageCrop: (NSRunningApplication) -> Bool) -> Target? {
        var pid: pid_t = 0
        guard AXUIElementGetPid(field, &pid) == .success,
              let window = element(field, kAXWindowAttribute), let windowFrame = frame(of: window)
        else { return nil }
        var crop: CGRect?
        var sawWebArea = false
        var node: AXUIElement? = field
        // The window's child that holds the field, so it is not taken for browser chrome.
        var branch: AXUIElement?
        for _ in 0..<200 {
            guard let current = node else { break }
            let role = attributeValue(current, kAXRoleAttribute) as? String
            if role == kAXWindowRole { break }
            // The outermost web area is the page; inner ones are frames within it.
            if role == "AXWebArea" {
                sawWebArea = true
                crop = frame(of: current)
            }
            branch = current
            node = element(current, kAXParentAttribute)
        }
        // Safari lets the page run under its toolbar, favorites bar and tab bar, so the web area
        // covers the whole window. Start the page below the wide bars along the window's top.
        if let page = crop, let children = attributeValue(window, kAXChildrenAttribute) as? [AXUIElement] {
            var top = page.minY
            for child in children where branch.map({ !CFEqual($0, child) }) ?? true {
                guard let bar = frame(of: child), bar.width >= windowFrame.width / 2,
                      bar.minY < windowFrame.minY + windowFrame.height / 3 else { continue }
                top = max(top, bar.maxY)
            }
            crop = CGRect(x: page.minX, y: top, width: page.width, height: page.maxY - top)
        }
        // Browsers and Chromium shells must never fall back to the whole window. The same
        // applies if any app exposes an AXWebArea but does not give us usable page bounds.
        guard let app = NSRunningApplication(processIdentifier: pid) else { return nil }
        let requiresPage = sawWebArea || needsPageCrop(app)
        guard let area = windowImageArea(window: windowFrame, page: crop, requiresPage: requiresPage)
        else { return nil }
        return Target(pid: pid, window: windowFrame, crop: requiresPage ? area : nil)
    }

    /// Captures the target and returns the JPEG with its OCR, or nil without permission, on
    /// failure, or after the timeout. Blocks the calling thread, so it must not run on the main
    /// thread.
    static func capture(_ target: Target) -> Image? {
        guard CGPreflightScreenCaptureAccess(), busy.tryStart() else { return nil }
        let done = DispatchSemaphore(value: 0)
        let box = ResultBox()
        let task = Task.detached {
            let image = await capturedImage(of: target)
            box.set(image)
            busy.finish()
            done.signal()
        }
        if done.wait(timeout: .now() + timeout) == .success { return box.get() }
        task.cancel()
        return nil
    }

    /// Exercise the same picker-free single-frame API as completion, restricted to the exact
    /// guide window in this process. No OCR, encoding, storage, or request to an AI service.
    static func discardGuideFrame(windowID: CGWindowID) {
        guard #available(macOS 14.0, *), CGPreflightScreenCaptureAccess() else { return }
        let pid = ProcessInfo.processInfo.processIdentifier
        Task.detached {
            #if TSUZUKI_TRACE_SCREEN_PERMISSION
            NSLog("Tsuzuki screen permission: guide looks up its own window")
            #endif
            guard let content = try? await SCShareableContent.excludingDesktopWindows(
                true, onScreenWindowsOnly: true),
                  let window = content.windows.first(where: {
                      $0.windowID == windowID && $0.owningApplication?.processID == pid
                  }) else { return }
            guard window.frame.width.isFinite, window.frame.width > 0,
                  let dimensions = checkedCaptureDimensions(
                      width: 64, height: 64 * window.frame.height / max(1, window.frame.width),
                      minimumHeight: 16) else { return }
            let configuration = SCStreamConfiguration()
            configuration.width = dimensions.width
            configuration.height = dimensions.height
            configuration.showsCursor = false
            configuration.capturesAudio = false
            let filter = SCContentFilter(desktopIndependentWindow: window)
            #if TSUZUKI_TRACE_SCREEN_PERMISSION
            NSLog("Tsuzuki screen permission: guide calls SCScreenshotManager")
            #endif
            let captured = (try? await SCScreenshotManager.captureImage(
                contentFilter: filter, configuration: configuration)) != nil
            #if TSUZUKI_TRACE_SCREEN_PERMISSION
            NSLog("Tsuzuki screen permission: guide frame captured=%@", String(captured))
            #else
            _ = captured
            #endif
        }
    }

    /// One capture at a time: a capture that outlived its deadline (the system's first OCR on a
    /// Mac is slow) is not joined by another that would only slow it down.
    private static let busy = Busy()

    private final class Busy: @unchecked Sendable {
        private let lock = NSLock()
        private var running = false
        func tryStart() -> Bool {
            lock.lock(); defer { lock.unlock() }
            if running { return false }
            running = true
            return true
        }
        func finish() { lock.lock(); running = false; lock.unlock() }
    }

    private final class ResultBox: @unchecked Sendable {
        private let lock = NSLock()
        private var value: Image?
        func set(_ image: Image?) { lock.lock(); value = image; lock.unlock() }
        func get() -> Image? { lock.lock(); defer { lock.unlock() }; return value }
    }

    private static func capturedImage(of target: Target) async -> Image? {
        guard #available(macOS 14.0, *) else { return nil }
        #if TSUZUKI_TRACE_SCREEN_PERMISSION
        NSLog("Tsuzuki screen permission: capture calls SCShareableContent")
        #endif
        guard let content = try? await SCShareableContent.excludingDesktopWindows(
            true, onScreenWindowsOnly: true) else { return nil }
        // The window that belongs to the field's app and lies where accessibility says it is.
        let candidates = content.windows.filter {
            $0.owningApplication?.processID == target.pid && $0.windowLayer == 0
        }
        guard let window = candidates.min(by: {
            distance($0.frame, target.window) < distance($1.frame, target.window)
        }), distance(window.frame, target.window) < 8 else { return nil }

        let frame = window.frame
        guard let area = windowImageArea(window: frame, page: target.crop, requiresPage: target.crop != nil)
        else { return nil }
        // Scale so that the kept area's longer side fits; never scale up past the screen's pixels.
        let pixelsPerPoint = NSScreen.screens
            .first(where: { $0.frame.width > 0 })?.backingScaleFactor ?? 2
        guard pixelsPerPoint.isFinite, pixelsPerPoint > 0 else { return nil }
        let scale = min(pixelsPerPoint, maxSide / max(area.width, area.height))
        // If the crop is small compared with the window, this may be much larger than maxSide.
        guard let dimensions = checkedCaptureDimensions(
            width: frame.width * scale, height: frame.height * scale) else { return nil }

        let configuration = SCStreamConfiguration()
        configuration.width = dimensions.width
        configuration.height = dimensions.height
        configuration.showsCursor = false
        let filter = SCContentFilter(desktopIndependentWindow: window)
        #if TSUZUKI_TRACE_SCREEN_PERMISSION
        NSLog("Tsuzuki screen permission: capture calls SCScreenshotManager")
        #endif
        guard let image = try? await SCScreenshotManager.captureImage(
            contentFilter: filter, configuration: configuration) else { return nil }

        let crop = CGRect(x: (area.minX - frame.minX) * scale, y: (area.minY - frame.minY) * scale,
                          width: area.width * scale, height: area.height * scale).integral
        guard let kept = image.cropping(to: crop), !Task.isCancelled,
              let jpeg = encode(kept) else { return nil }
        // OCR reads the pixels that are encoded, so its rectangles fit the sent image.
        return Image(jpeg: jpeg, ocr: TextRecognizer.recognize(kept))
    }

    private static func encode(_ image: CGImage) -> Data? {
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            data, "public.jpeg" as CFString, 1, nil) else { return nil }
        CGImageDestinationAddImage(destination, image, [
            kCGImageDestinationLossyCompressionQuality: jpegQuality,
        ] as CFDictionary)
        return CGImageDestinationFinalize(destination) ? data as Data : nil
    }

    private static func distance(_ a: CGRect, _ b: CGRect) -> CGFloat {
        abs(a.minX - b.minX) + abs(a.minY - b.minY) + abs(a.width - b.width) + abs(a.height - b.height)
    }

    private static func attributeValue(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
    }

    private static func element(_ element: AXUIElement, _ name: String) -> AXUIElement? {
        guard let value = attributeValue(element, name), CFGetTypeID(value) == AXUIElementGetTypeID()
        else { return nil }
        return (value as! AXUIElement)
    }

    private static func frame(of element: AXUIElement) -> CGRect? {
        var origin = CGPoint.zero
        var size = CGSize.zero
        guard let position = attributeValue(element, kAXPositionAttribute),
              CFGetTypeID(position) == AXValueGetTypeID(),
              AXValueGetValue(position as! AXValue, .cgPoint, &origin),
              let extent = attributeValue(element, kAXSizeAttribute),
              CFGetTypeID(extent) == AXValueGetTypeID(),
              AXValueGetValue(extent as! AXValue, .cgSize, &size) else { return nil }
        return CGRect(origin: origin, size: size)
    }
}
