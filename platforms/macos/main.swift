import AppKit
import ApplicationServices
import Carbon
import Darwin
import Security

private struct Field {
    let element: AXUIElement
    let text: String
    /// Where the caret is in `text`, in UTF-16 units.
    let offset: Int
    let caret: CGRect
    /// When AX's numeric range cannot describe the position, insert at the app's own caret.
    var insertAtKeyboardCaret = false
    var skipFollowingLinePlaceholder = false
    /// The style of the text at the caret, read for display-budget estimation and suggestions.
    let style: () -> NSAttributedString?

    func sameInsertionPoint(as other: Field) -> Bool {
        CFEqual(element, other.element) && text == other.text && offset == other.offset
    }

    func matches(_ other: Field) -> Bool {
        sameInsertionPoint(as: other) && caret == other.caret
    }
}

private let stateLog = StateLog(path: ProcessInfo.processInfo.environment["TSUZUKI_STATE_LOG"])

#if TSUZUKI_DEMO_INPUT
private let demoInputEnabled = true
#else
private let demoInputEnabled = false
#endif

private func logState(_ line: @autoclosure () -> String, state: String? = nil) {
    stateLog.write(line(), app: NSWorkspace.shared.frontmostApplication?.bundleIdentifier, state: state)
}

private func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else {
        return nil
    }
    return value
}

/// The accessible title of the app's focused window.
/// The engine's name for why completion is held back.
private func focusHold(_ hold: PrivacyHold) -> FocusHold {
    switch hold {
    case .passwordManager: return .passwordManager
    case .privateWindow: return .privateWindow
    case .passwordField: return .passwordField
    case .sensitiveSite: return .sensitiveSite
    }
}

/// The address of the page an element sits in: the AXURL of the outermost web area above it,
/// looking up to 64 levels, so that a field in a frame counts as the page around it. Nil outside a
/// web page.
private func pageAddress(of element: AXUIElement) -> String? {
    var node = element
    var address: String?
    for _ in 0..<64 {
        if isWebArea(node), let value = attribute(node, kAXURLAttribute) {
            if let url = value as? URL {
                address = url.absoluteString
            } else if let text = value as? String {
                address = text
            }
        }
        guard let parent = attribute(node, kAXParentAttribute),
              CFGetTypeID(parent) == AXUIElementGetTypeID() else { break }
        node = parent as! AXUIElement
    }
    return address
}

/// Whether each page showed a sensitive site, by app and window title, which changes with the
/// page. Used on the main thread.
private var sensitivePages: [String: Bool] = [:]

/// Whether `element`, in a browser, sits on a finance, account or government site in the engine's
/// list. The walk up to the page runs once a window title.
private func onSensitiveSite(_ element: AXUIElement, app: NSRunningApplication,
                             windowTitle: () -> String?) -> Bool {
    guard webBrowsers.contains(app.bundleIdentifier ?? "") else { return false }
    let key = windowTitle().map { "\(app.processIdentifier)\u{0}\($0)" }
    if let key, let known = sensitivePages[key] { return known }
    guard let address = pageAddress(of: element) else { return false }
    let sensitive = isSensitiveSite(address: address)
    if let key {
        if sensitivePages.count >= 256 { sensitivePages.removeAll() }
        sensitivePages[key] = sensitive
    }
    return sensitive
}

private func focusedWindowTitle(_ app: NSRunningApplication) -> String? {
    guard let window = attribute(AXUIElementCreateApplication(app.processIdentifier), kAXFocusedWindowAttribute),
          CFGetTypeID(window) == AXUIElementGetTypeID() else { return nil }
    return attribute(window as! AXUIElement, kAXTitleAttribute) as? String
}

private func bounds(_ element: AXUIElement, _ range: inout CFRange) -> CGRect? {
    var value: CFTypeRef?
    var rect = CGRect.zero
    guard let parameter = AXValueCreate(.cfRange, &range),
          AXUIElementCopyParameterizedAttributeValue(
              element, kAXBoundsForRangeParameterizedAttribute as CFString, parameter, &value
          ) == .success, let value, CFGetTypeID(value) == AXValueGetTypeID(),
          AXValueGetValue(value as! AXValue, .cgRect, &rect) else { return nil }
    return rect
}

/// WebKit's text-marker attributes. A web area that is itself the editable root (the body of a
/// message in Mail) answers neither AXValue nor AXSelectedTextRange, only these.
private func parameterized(_ element: AXUIElement, _ name: String, _ parameter: CFTypeRef) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyParameterizedAttributeValue(element, name as CFString, parameter, &value) == .success
    else { return nil }
    return value
}

private func markerString(_ element: AXUIElement, from: CFTypeRef, to: CFTypeRef) -> String? {
    guard let range = parameterized(element, "AXTextMarkerRangeForUnorderedTextMarkers", [from, to] as CFArray)
    else { return nil }
    return parameterized(element, "AXStringForTextMarkerRange", range) as? String
}

private func markerBounds(_ element: AXUIElement, from: CFTypeRef, to: CFTypeRef) -> CGRect? {
    guard let range = parameterized(element, "AXTextMarkerRangeForUnorderedTextMarkers", [from, to] as CFArray)
    else { return nil }
    return markerBounds(element, range: range)
}

private func markerBounds(_ element: AXUIElement, range: CFTypeRef) -> CGRect? {
    var rect = CGRect.zero
    guard let value = parameterized(element, "AXBoundsForTextMarkerRange", range),
          CFGetTypeID(value) == AXValueGetTypeID(),
          AXValueGetValue(value as! AXValue, .cgRect, &rect) else { return nil }
    return rect
}

/// The styled text of the character before the caret (of the first one at the start of a field),
/// whose attributes name its font.
private func styledCharacter(_ element: AXUIElement, at selection: Int) -> NSAttributedString? {
    var range = CFRange(location: max(selection - 1, 0), length: 1)
    guard let parameter = AXValueCreate(.cfRange, &range),
          let string = parameterized(element, kAXAttributedStringForRangeParameterizedAttribute, parameter)
              as? NSAttributedString, string.length > 0 else { return nil }
    return string
}

/// The same for a field read through text markers.
private func styledCharacter(_ reader: WebAreaReader, at caret: CFTypeRef) -> NSAttributedString? {
    guard let previous = reader.marker(before: caret),
          let range = parameterized(reader.element, "AXTextMarkerRangeForUnorderedTextMarkers",
                                    [previous, caret] as CFArray),
          let string = parameterized(reader.element, "AXAttributedStringForTextMarkerRange", range)
              as? NSAttributedString, string.length > 0 else { return nil }
    return string
}

private func fieldFrame(of element: AXUIElement) -> CGRect? {
    var point = CGPoint.zero
    var size = CGSize.zero
    guard let position = attribute(element, kAXPositionAttribute), CFGetTypeID(position) == AXValueGetTypeID(),
          AXValueGetValue(position as! AXValue, .cgPoint, &point),
          let extent = attribute(element, kAXSizeAttribute), CFGetTypeID(extent) == AXValueGetTypeID(),
          AXValueGetValue(extent as! AXValue, .cgSize, &size), size.width > 0 else { return nil }
    return CGRect(origin: point, size: size)
}

/// Use a native field's empty line only when both AX line ranges agree about a
/// soft break at the end of a single paragraph. The break itself provides the row height.
private func nativeSoftLineCaret(_ element: AXUIElement, text: String, offset: Int) -> CGRect? {
    guard offset > 1, offset == text.utf16.count, text.utf16.last == 0x2028,
          !text.utf16.contains(where: { $0 != 0x2028 && isLineBreak($0) }),
          let line = parameterized(element, kAXLineForIndexParameterizedAttribute,
                                   NSNumber(value: offset - 1)) as? Int,
          line >= 0, line < Int.max else { return nil }
    func lineRange(_ index: Int) -> CFRange? {
        var range = CFRange()
        guard let value = parameterized(element, kAXRangeForLineParameterizedAttribute, NSNumber(value: index)),
              CFGetTypeID(value) == AXValueGetTypeID(),
              AXValueGetValue(value as! AXValue, .cfRange, &range) else { return nil }
        return range
    }
    guard let prior = lineRange(line), prior.location >= 0, prior.location < offset,
          prior.length == offset - prior.location,
          let next = lineRange(line + 1), next.location == offset, next.length == 0,
          let frame = fieldFrame(of: element) else { return nil }
    var firstRange = CFRange(location: 0, length: 1)
    var separatorRange = CFRange(location: offset - 1, length: 1)
    guard let first = bounds(element, &firstRange),
          let separator = bounds(element, &separatorRange) else { return nil }
    return nativeSoftLineCaret(first: first, separator: separator, field: frame)
}

/// Whether the field takes text: its selected text or its value can be set (Messages' compose
/// field refuses the first and takes the second).
private func isWritable(_ element: AXUIElement) -> Bool {
    func settable(_ name: String) -> Bool {
        var writable = DarwinBoolean(false)
        return AXUIElementIsAttributeSettable(element, name as CFString, &writable) == .success && writable.boolValue
    }
    return fieldTakesText(selectedTextSettable: settable(kAXSelectedTextAttribute),
                          valueSettable: settable(kAXValueAttribute))
}

private func width(of element: AXUIElement) -> CGFloat? {
    var size = CGSize.zero
    guard let extent = attribute(element, kAXSizeAttribute), CFGetTypeID(extent) == AXValueGetTypeID(),
          AXValueGetValue(extent as! AXValue, .cgSize, &size) else { return nil }
    return size.width
}

private func elementTop(_ element: AXUIElement) -> CGFloat? {
    var point = CGPoint.zero
    guard let value = attribute(element, kAXPositionAttribute), CFGetTypeID(value) == AXValueGetTypeID(),
          AXValueGetValue(value as! AXValue, .cgPoint, &point) else { return nil }
    return point.y
}

/// Tags the key events that this app posts to type text.
private let typedTextMarker: Int64 = 0x5453_5A4B // "TSZK"

/// What the focused field reports about text being composed by an input method.
private func markedText(_ element: AXUIElement) -> MarkedText {
    judgeMarkedText(role: attribute(element, kAXRoleAttribute) as? String) {
        let name = "AXTextInputMarkedRange"
        var value: CFTypeRef?
        switch AXUIElementCopyAttributeValue(element, name as CFString, &value) {
        case .success:
            var marked = CFRange()
            guard let value, CFGetTypeID(value) == AXValueGetTypeID(),
                  AXValueGetValue(value as! AXValue, .cfRange, &marked) else { return .notARange }
            return .range(length: marked.length)
        case .noValue:
            var names: CFArray?
            let listed = AXUIElementCopyAttributeNames(element, &names) == .success
                && (names as? [String])?.contains(name) == true
            return .noValue(listed: listed)
        default:
            return .failed
        }
    }
}

/// A web area's text markers, read through accessibility.
private struct WebAreaReader: TextMarkerReader {
    let element: AXUIElement

    var startMarker: CFTypeRef? { attribute(element, "AXStartTextMarker") }
    var endMarker: CFTypeRef? { attribute(element, "AXEndTextMarker") }

    var selectedRange: AXTextMarkerRange? {
        guard let selected = attribute(element, "AXSelectedTextMarkerRange"),
              CFGetTypeID(selected) == AXTextMarkerRangeGetTypeID() else { return nil }
        return (selected as! AXTextMarkerRange)
    }

    var selectedMarkers: (start: CFTypeRef, end: CFTypeRef)? {
        guard let range = selectedRange else { return nil }
        return (AXTextMarkerRangeCopyStartMarker(range), AXTextMarkerRangeCopyEndMarker(range))
    }

    func string(from: CFTypeRef, to: CFTypeRef) -> String? {
        markerString(element, from: from, to: to)
    }

    func bounds(from: CFTypeRef, to: CFTypeRef) -> CGRect? {
        markerBounds(element, from: from, to: to)
    }

    func marker(before: CFTypeRef) -> CFTypeRef? {
        parameterized(element, "AXPreviousTextMarkerForTextMarker", before)
    }

    func element(at marker: CFTypeRef) -> AXUIElement? {
        guard let leaf = parameterized(element, "AXUIElementForTextMarker", marker),
              CFGetTypeID(leaf) == AXUIElementGetTypeID() else { return nil }
        return (leaf as! AXUIElement)
    }

    func isEditable(at marker: CFTypeRef) -> Bool {
        guard let leaf = element(at: marker) else { return false }
        return attribute(leaf, "AXEditableAncestor") != nil
    }
}

private func isWebArea(_ element: AXUIElement) -> Bool {
    attribute(element, kAXRoleAttribute) as? String == AXName.webArea
}

/// The field's whole text: AXValue, or for a web area edited as a whole, which keeps an empty
/// AXValue, the text between its first and last text markers.
private func fieldText(_ element: AXUIElement) -> String? {
    if isWebArea(element) { return WebAreaReader(element: element).wholeText }
    return attribute(element, kAXValueAttribute) as? String
}

/// Whether the current input source can compose text (see `inputSourceComposes`).
private func inputMethodActive() -> Bool {
    guard let input = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
          let type = TISGetInputSourceProperty(input, kTISPropertyInputSourceType) else { return false }
    let layout = CFEqual(Unmanaged<CFString>.fromOpaque(type).takeUnretainedValue(), kTISTypeKeyboardLayout)
    let id = TISGetInputSourceProperty(input, kTISPropertyInputSourceID)
        .map { Unmanaged<CFString>.fromOpaque($0).takeUnretainedValue() as String }
    return inputSourceComposes(isKeyboardLayout: layout, sourceID: id)
}

/// Where an AX selection offset falls in the field's AXValue (see `valueOffset(text:…)`): the
/// end of the field's last line is read from its line ranges.
private func valueOffset(_ element: AXUIElement, text: String, selection: Int) -> Int? {
    try? valueOffset(text: text, selection: selection) {
        guard let first = attribute(element, "AXInsertionPointLineNumber") as? Int else { return nil }
        var total = 0
        for line in try caretLineScan(start: first) {
            var value: CFTypeRef?
            var range = CFRange()
            guard AXUIElementCopyParameterizedAttributeValue(
                      element, kAXRangeForLineParameterizedAttribute as CFString,
                      NSNumber(value: line), &value) == .success,
                  let value, CFGetTypeID(value) == AXValueGetTypeID(),
                  AXValueGetValue(value as! AXValue, .cfRange, &range) else { break }
            let end = try caretLineEnd(location: range.location, length: range.length)
            guard range.length != 0 else { break }
            total = max(total, end)
        }
        return total
    }
}

/// The roles of an element's ancestors, read one at a time as they are asked for.
private func ancestorRoles(of element: AXUIElement) -> UnfoldSequence<String?, AXUIElement?> {
    sequence(state: Optional(element)) { node -> String?? in
        guard let current = node, let parent = attribute(current, kAXParentAttribute),
              CFGetTypeID(parent) == AXUIElementGetTypeID() else { return nil }
        let next = parent as! AXUIElement
        node = next
        return .some(attribute(next, kAXRoleAttribute) as? String)
    }
}

/// Mail sometimes omits AXFocusedUIElement for its WebKit composer. Only follow
/// the compose window's container path, and require positive focus and editability.
private func focusedMailBody() -> AXUIElement? {
    guard let app = NSWorkspace.shared.frontmostApplication, app.bundleIdentifier == "com.apple.mail",
          let window = attribute(AXUIElementCreateApplication(app.processIdentifier), kAXFocusedWindowAttribute),
          CFGetTypeID(window) == AXUIElementGetTypeID() else { return nil }
    var node = window as! AXUIElement
    for role in [kAXGroupRole, kAXGroupRole, kAXScrollAreaRole, AXName.webArea] {
        guard let children = attribute(node, kAXChildrenAttribute) as? [AXUIElement],
              let child = children.first(where: { attribute($0, kAXRoleAttribute) as? String == role })
        else { return nil }
        node = child
    }
    guard attribute(node, kAXFocusedAttribute) as? Bool == true, isWritable(node),
          webAreaEditable(WebAreaReader(element: node)) else { return nil }
    return node
}

/// Embedded web views can report focus on the host application's AX object even when
/// the system-wide query returns nothing. Require focus in the current process and a
/// writable text field before trusting the app-level answer.
private func rawFocusedElement(_ system: AXUIElement, app: NSRunningApplication) -> AXUIElement? {
    if let focused = attribute(system, kAXFocusedUIElementAttribute),
       CFGetTypeID(focused) == AXUIElementGetTypeID() {
        return (focused as! AXUIElement)
    }
    let application = AXUIElementCreateApplication(app.processIdentifier)
    if let focused = attribute(application, kAXFocusedUIElementAttribute),
       CFGetTypeID(focused) == AXUIElementGetTypeID() {
        let element = focused as! AXUIElement
        var pid: pid_t = 0
        if AXUIElementGetPid(element, &pid) == .success, pid == app.processIdentifier,
           attribute(element, kAXFocusedAttribute) as? Bool == true,
           isCompletionTarget(element), isWritable(element) {
            return element
        }
    }
    return focusedMailBody()
}

/// Look through a button that hides a focused text field (see `hiddenField`).
private func focusedElement(_ system: AXUIElement, app: NSRunningApplication) -> AXUIElement? {
    guard let element = rawFocusedElement(system, app: app) else { return nil }
    return fieldHidden(in: element) ?? element
}

/// The nearest web area an element sits in, looking up to 12 levels.
private func enclosingWebArea(of element: AXUIElement) -> AXUIElement? {
    var node = element
    for _ in 0..<12 {
        guard let parent = attribute(node, kAXParentAttribute),
              CFGetTypeID(parent) == AXUIElementGetTypeID() else { break }
        node = parent as! AXUIElement
        if isWebArea(node) { return node }
    }
    return nil
}

/// Chromium editors can give empty numeric range bounds at paragraph boundaries. The web
/// area's selected text markers can still point to the exact position within the focused field.
private func webEditorCaret(_ field: AXUIElement) -> CGRect? {
    guard let area = enclosingWebArea(of: field) else { return nil }
    let reader = WebAreaReader(element: area)
    guard let range = reader.selectedRange else { return nil }
    let caret = AXTextMarkerRangeCopyStartMarker(range)
    guard let node = reader.element(at: caret) else { return nil }
    let ancestors = sequence(first: node) { node -> AXUIElement? in
        guard let parent = attribute(node, kAXParentAttribute),
              CFGetTypeID(parent) == AXUIElementGetTypeID() else { return nil }
        return (parent as! AXUIElement)
    }
    guard ancestors.prefix(32).contains(where: { CFEqual($0, field) }),
          (parameterized(area, "AXStringForTextMarkerRange", range) as? String)?.isEmpty == true
    else { return nil }
    return textMarkerCaret(collapsed: markerBounds(area, range: range)) {
        // The preceding character can locate the caret only within the same text node.
        // At the beginning of another paragraph, it could put the overlay on the wrong line.
        guard let previous = reader.marker(before: caret),
              let previousNode = reader.element(at: previous), CFEqual(previousNode, node),
              let text = reader.string(from: previous, to: caret),
              text.count == 1, text.last?.isNewline == false else { return nil }
        return reader.bounds(from: previous, to: caret)
    }
}

/// Chromium can return no numeric caret geometry at the end of an empty line.
private func emptyWebLineCaret(_ field: AXUIElement, placeholder: Bool) -> CGRect? {
    var source = WebAreaReader(element: field)
    var selectedRange = source.selectedRange
    if selectedRange == nil, let area = enclosingWebArea(of: field) {
        source = WebAreaReader(element: area)
        selectedRange = source.selectedRange
    }
    guard let range = selectedRange,
          CFEqual(AXTextMarkerRangeCopyStartMarker(range), AXTextMarkerRangeCopyEndMarker(range)),
          let leaf = source.element(at: AXTextMarkerRangeCopyStartMarker(range)),
          let rect = markerBounds(source.element, range: range),
          rect.height > 0, !rect.isNull, !rect.isInfinite,
          let frame = fieldFrame(of: field), frame.contains(rect.origin),
          rect.maxY <= frame.maxY else { return nil }
    let role = attribute(leaf, kAXRoleAttribute) as? String
    let value = attribute(leaf, kAXValueAttribute) as? String
    if placeholder {
        guard role == kAXStaticTextRole, value == "\u{FEFF}", rect.width == 0 else { return nil }
    } else {
        // The marker lands on the empty paragraph itself, whose rect spans the line.
        guard role == kAXGroupRole, (value ?? "").isEmpty,
              (attribute(leaf, kAXChildrenAttribute) as? [AXUIElement])?.isEmpty != false,
              fieldFrame(of: leaf) == rect else { return nil }
    }
    var node = leaf
    for _ in 0..<32 {
        if CFEqual(node, field) {
            return CGRect(x: rect.minX, y: rect.minY, width: 0, height: rect.height)
        }
        guard let parent = attribute(node, kAXParentAttribute),
              CFGetTypeID(parent) == AXUIElementGetTypeID() else { break }
        node = parent as! AXUIElement
    }
    return nil
}

/// The bounds around the caret of a field found by `fieldHidden`, taken from the text markers of
/// the web area around it, which follow the text as it shows.
private struct MarkerCaret {
    let reader: WebAreaReader
    let marker: CFTypeRef

    init?(_ element: AXUIElement) {
        guard let area = enclosingWebArea(of: element) else { return nil }
        reader = WebAreaReader(element: area)
        guard let start = reader.selectedMarkers?.start else { return nil }
        marker = start
    }

    var bounds: CaretBounds {
        CaretBounds(
            previousCharacter: {
                reader.marker(before: marker).flatMap { reader.bounds(from: $0, to: marker) }
            },
            collapsed: { reader.bounds(from: marker, to: marker) },
            firstCharacter: { nil },
            fieldTop: { nil })
    }
}

private func fieldHidden(in element: AXUIElement) -> AXUIElement? {
    let role = { (node: AXUIElement) in attribute(node, kAXRoleAttribute) as? String }
    return hiddenField(
        focusedRole: role(element),
        candidates: {
            guard let area = enclosingWebArea(of: element),
                  let caret = WebAreaReader(element: area).selectedMarkers?.start,
                  let leaf = parameterized(area, "AXUIElementForTextMarker", caret),
                  CFGetTypeID(leaf) == AXUIElementGetTypeID() else { return [] }
            let held = leaf as! AXUIElement
            guard let editable = attribute(held, "AXEditableAncestor"),
                  CFGetTypeID(editable) == AXUIElementGetTypeID() else { return [held] }
            return [held, editable as! AXUIElement]
        },
        role: role,
        isFocused: { attribute($0, kAXFocusedAttribute) as? Bool == true })
}

/// Whether the focused element is a text input that can be completed (see `isCompletionTarget`).
private func isCompletionTarget(_ element: AXUIElement) -> Bool {
    isCompletionTarget(
        role: attribute(element, kAXRoleAttribute) as? String,
        subrole: attribute(element, kAXSubroleAttribute) as? String,
        ancestorRoles: ancestorRoles(of: element),
        description: attribute(element, kAXDescriptionAttribute) as? String,
        identifier: attribute(element, kAXIdentifierAttribute) as? String,
        width: width(of: element))
}

private final class Prototype: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let system = AXUIElementCreateSystemWide()
    private var engine: Engine?
    private var host: Host?
    private var suggestionShown = false
    private var menuItem: NSStatusItem?
    private var startItem: NSMenuItem?
    private var panel: NSPanel?
    private var tap: CFMachPort?
    private var timer: Timer?
    private var field: Field?
    /// Set when the icon turned gray to wait for a key; nothing starts a suggestion until then.
    private var awaitingKey = false
    private var consumedKey: KeyboardTapKey?
    private var probeItem: NSMenuItem?
    private var probeTimer: Timer?

    func applicationDidFinishLaunching(_ notification: Notification) {
        #if TSUZUKI_TRACE_SCREEN_PERMISSION
        NSLog("Tsuzuki screen permission: launch pid=%d", ProcessInfo.processInfo.processIdentifier)
        #endif
        // Every accessibility read below runs on the main thread, some of them inside the keyboard
        // tap. Without a limit an unresponsive app holds each call for several seconds and keyboard
        // input stalls system-wide. The system-wide element's timeout applies to all elements.
        AXUIElementSetMessagingTimeout(system, 0.5)
        let status = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        status.button?.imagePosition = .imageLeading
        let menu = NSMenu()
        let start = NSMenuItem(title: texts.pause, action: #selector(toggle), keyEquivalent: "")
        start.target = self
        menu.addItem(start)
        let guideItem = NSMenuItem(title: texts.welcome, action: #selector(showGuide), keyEquivalent: "")
        guideItem.target = self
        menu.addItem(guideItem)
        let reportItem = NSMenuItem(title: texts.reportProblem, action: #selector(reportProblem), keyEquivalent: "")
        reportItem.target = self
        menu.addItem(reportItem)
        // Support can ask users to open the menu with Option held.
        let probeItem = NSMenuItem(title: diagnosticText("diagnoseInputMenu"), action: #selector(probe), keyEquivalent: "")
        probeItem.target = self
        probeItem.isHidden = true
        menu.addItem(probeItem)
        self.probeItem = probeItem
        menu.addItem(.separator())
        // A line of text, not a command: it only tells the user which version is running.
        if let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String {
            let versionItem = NSMenuItem(
                title: texts.version.replacingOccurrences(of: "{version}", with: version),
                action: nil, keyEquivalent: "")
            versionItem.isEnabled = false
            menu.addItem(versionItem)
        }
        menu.delegate = self
        menu.addItem(NSMenuItem(title: texts.quit, action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
        status.menu = menu
        menuItem = status
        startItem = start

        // The engine lives as long as the app so that sign-in works before the test is started.
        let callbacks = Host(owner: self)
        do {
            engine = try Engine(host: callbacks)
            host = callbacks
        } catch {
            status.button?.title = "Tsuzuki: engine failed"
            NSLog("Tsuzuki engine failed to start: %@", "\(error)")
        }
        refreshStatus()
        // A new user starts with the first-run guide; completion starts when it closes.
        switch launchStep(engineRunning: engine != nil, welcomed: engine?.welcomed() ?? false,
                          resumeGuide: ScreenRecordingResume.connection() != nil) {
        case .showGuide: showGuide()
        case .startCompletion: startCompletion(interactive: false)
        case .nothing: break
        }
        // Vision prepares its text model on first use, which takes long on a Mac that has not
        // run it; do that now, in the background, rather than during the first capture.
        DispatchQueue.global(qos: .utility).async { TextRecognizer.warmUp() }
        // Someone who finished the guide before window images existed has not been asked for
        // Screen Recording; the guide asks everyone else.
        let screenCaptureGranted = CGPreflightScreenCaptureAccess()
        #if TSUZUKI_TRACE_SCREEN_PERMISSION
        NSLog("Tsuzuki screen permission: launch preflight granted=%@", String(screenCaptureGranted))
        #endif
        if shouldRequestScreenCapture(welcomed: engine?.welcomed() ?? false, granted: screenCaptureGranted,
                                      asked: ScreenCaptureAsked.value()) {
            ScreenCaptureAsked.record()
            #if TSUZUKI_TRACE_SCREEN_PERMISSION
            NSLog("Tsuzuki screen permission: launch calls CGRequestScreenCaptureAccess")
            #endif
            _ = CGRequestScreenCaptureAccess()
        }
        // Check hourly for edits made to MEMORY.md outside the app.
        memoryStamp = memoryModified()
        memoryTimer = Timer.scheduledTimer(withTimeInterval: 60 * 60, repeats: true) { [weak self] _ in
            self?.reloadMemoryIfChanged()
        }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        probeItem?.isHidden = !NSEvent.modifierFlags.contains(.option)
    }

    private let noticeCard = NoticeCardController()

    /// Shows the card of a notice, in the language of the menu.
    fileprivate func showCard(_ notice: CardNotice) {
        var text = localeText(language: language, key: notice.textKey)
        if notice == .accessibilityNeeded {
            let pane = localeText(language: language, key: accessibilitySettingsPaneKey())
            let instructions = localeText(language: language, key: "accessibilityInstructions")
            text += "\n" + instructions.replacingOccurrences(of: "{pane}", with: pane)
        }
        noticeCard.show(notice, text: text, anchor: menuItem?.button)
    }

    private var guide: GuideWindow?

    /// Opens the first-run guide, or brings it to the front.
    /// Opens the feedback form for the menu's language in the default browser.
    @objc private func reportProblem() {
        let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? ""
        guard let url = URL(string: feedbackUrl(language: language, version: version)),
              url.scheme == "https" else { return }
        NSWorkspace.shared.open(url)
    }

    @objc private func showGuide() {
        if let guide { return guide.show() }
        guard let engine else { return }
        let window = GuideWindow(
            engine: engine, language: language,
            onClosed: { [weak self] in
                self?.guide = nil
                self?.startCompletion(interactive: false)
                self?.refreshStatus()
            },
            reopen: { [weak self] in self?.showGuide() })
        guide = window
        // Keep the app an accessory so opening the guide does not add it to Dock recents.
        window.show()
    }

    /// Pauses or resumes completion; before completion has started, starts it.
    @objc private func toggle() {
        guard timer != nil else { return startCompletion(interactive: true) }
        guard let engine else { return }
        let paused = !engine.status(language: language).paused
        do {
            try engine.setPaused(paused: paused)
        } catch {
            report("The setting could not be saved.")
            return
        }
        if paused {
            engine.dismiss()
            hide()
        }
        refreshStatus()
    }

    /// Starts completion. Only an explicit Resume action requests Accessibility from macOS.
    private func startCompletion(interactive: Bool) {
        guard timer == nil else { return }
        // Nothing is sent before the user has agreed in the guide.
        let check = startCheck(interactive: interactive, consentGiven: Consent.given()) {
            let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: interactive]
            return AXIsProcessTrustedWithOptions(options as CFDictionary)
        }
        switch check {
        case .needsConsent(let show):
            if show { showGuide() }
            return
        case .needsAccessibility:
            stopCompletionForMissingAccessibility()
            return
        case .proceed:
            break
        }

        let mask = (CGEventMask(1) << CGEventType.keyDown.rawValue)
            | (CGEventMask(1) << CGEventType.keyUp.rawValue)
            | (CGEventMask(1) << CGEventType.leftMouseDown.rawValue)
            | (CGEventMask(1) << CGEventType.rightMouseDown.rawValue)
            | (CGEventMask(1) << CGEventType.otherMouseDown.rawValue)
            | (CGEventMask(1) << CGEventType.mouseMoved.rawValue)
            | (CGEventMask(1) << CGEventType.leftMouseDragged.rawValue)
            | (CGEventMask(1) << CGEventType.rightMouseDragged.rawValue)
            | (CGEventMask(1) << CGEventType.scrollWheel.rawValue)
        guard let port = CGEvent.tapCreate(
            tap: .cgSessionEventTap, place: .headInsertEventTap, options: .defaultTap,
            eventsOfInterest: mask,
            callback: { _, type, event, context in
                guard let context else { return Unmanaged.passUnretained(event) }
                let prototype = Unmanaged<Prototype>.fromOpaque(context).takeUnretainedValue()
                return prototype.handle(type, event) ? nil : Unmanaged.passUnretained(event)
            },
            userInfo: Unmanaged.passUnretained(self).toOpaque()
        ), let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, port, 0) else {
            if interactive {
                report(localeText(language: language, key: "keyboardTapAlert"))
            } else {
                menuItem?.button?.title = " " + localeText(language: language, key: "keyboardAccessNeeded")
            }
            return
        }

        guard engine != nil else {
            CFMachPortInvalidate(port)
            if interactive { report("The completion engine is not running.") }
            return
        }

        tap = port
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: port, enable: true)
        timer = Timer.scheduledTimer(withTimeInterval: 0.15, repeats: true) { [weak self] _ in
            self?.poll()
        }
        menuItem?.button?.title = ""
        refreshStatus()
    }

    private func stopCompletionForMissingAccessibility() {
        timer?.invalidate()
        timer = nil
        if let port = tap {
            tap = nil
            CFMachPortInvalidate(port)
        }
        consumedKey = nil
        composition.reset()
        fieldStatus = FieldStatusTracker()
        awaitingKey = true
        engine?.dismiss()
        engine?.focusStatus(hasField: false, held: nil)
        reset()
        refreshStatus()
        showCard(.accessibilityNeeded)
    }

    /// Describes the focused field of any app so that browsers and other editors can be compared
    /// with each other. It reports structure only (roles, flags, lengths, rectangles), never the text.
    private var memoryTimer: Timer?
    private var memoryStamp: Date?

    private func memoryModified() -> Date? {
        guard let path = engine?.memoryPath() else { return nil }
        return (try? FileManager.default.attributesOfItem(atPath: path))?[.modificationDate] as? Date
    }

    private func reloadMemoryIfChanged() {
        let stamp = memoryModified()
        guard stamp != memoryStamp else { return }
        memoryStamp = stamp
        engine?.reloadMemory()
    }

    @objc private func probe() {
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
        guard AXIsProcessTrustedWithOptions(options as CFDictionary) else {
            let pane = localeText(language: language, key: accessibilitySettingsPaneKey())
            report(diagnosticText("diagnoseInputMacPermission").replacingOccurrences(of: "{pane}", with: pane))
            return
        }
        // Chrome and Electron expose web content only after assistive technology asks for it.
        let app = NSWorkspace.shared.frontmostApplication
        let enableStatus = enableEditorAccessibility(for: app)
        probeTimer?.invalidate()
        probeTimer = Timer.scheduledTimer(withTimeInterval: 3, repeats: false) { [weak self] _ in
            guard let self else { return }
            self.probeTimer = nil
            let currentApp = NSWorkspace.shared.frontmostApplication
            let status = currentApp?.processIdentifier == app?.processIdentifier
                ? enableStatus : self.enableEditorAccessibility(for: currentApp)
            self.describeFocus(app: currentApp, enableStatus: status)
        }
    }

    private func diagnosticText(_ key: String) -> String {
        localeText(language: language, key: key)
    }

    private func enableEditorAccessibility(for app: NSRunningApplication?) -> String {
        guard let app else { return "not attempted" }
        let element = AXUIElementCreateApplication(app.processIdentifier)
        let manual = AXUIElementSetAttributeValue(
            element, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        let enhanced = AXUIElementSetAttributeValue(
            element, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
        return "AXManualAccessibility \(manual.rawValue), AXEnhancedUserInterface \(enhanced.rawValue)"
    }

    private func usable(_ rect: CGRect) -> Bool {
        rect.height > 0 && !rect.isNull && !rect.isInfinite
    }

    private enum LeafResult {
        case rect(CGRect)
        case ambiguous
        case none
    }

    /// Asks the text leaf that holds the character at `offset` (a position in AXSelectedTextRange
    /// space) for that character's rect.
    ///
    /// Chrome returns empty rects for ranges on a contenteditable itself, but its static-text
    /// leaves answer. Two details of its offsets matter. AXSelectedTextRange skips the newline
    /// between blocks yet counts one inside a block (<br>), while AXValue contains both, so the
    /// leaves are matched against AXValue and a gap newline is counted only between leaves that
    /// are neighbours in the same parent (a gap beside another node, such as an inline image, is not
    /// counted either). Leaves are walked depth first so that inline elements stay in document order.
    /// A caret at the end of a block cannot be told from the start of the next block (or an empty
    /// line), because both have the same offset; that case is reported as ambiguous.
    private func leafBounds(_ element: AXUIElement, offset: Int) -> LeafResult {
        let deadline = DispatchTime.now() + .milliseconds(75)
        let budget = CaretTraversalBudget(hasTime: { DispatchTime.now() < deadline })
        guard let value = (attribute(element, kAXValueAttribute) as? String)?.utf16.map({ $0 }),
              let leaves = boundedCaretLeaves(element, budget: budget, children: {
                  attribute($0, kAXChildrenAttribute) as? [AXUIElement] ?? []
              }, isLeaf: {
                  let role = attribute($0, kAXRoleAttribute) as? String
                  return role == kAXStaticTextRole || role == "AXListMarker"
              }) else { return .none }

        var cursor = 0   // position in AXValue
        var start = 0    // position in AXSelectedTextRange space
        var previous: (parent: Int, index: Int)?
        var target: (leaf: AXUIElement, local: Int, atEnd: Bool, valueEnd: Int)?
        var boundaryAfterTarget = false
        var leafAfterTarget = false
        for (leaf, parent, index) in leaves {
            guard budget.hasTime() else { return .none }
            guard let text = (attribute(leaf, kAXValueAttribute) as? String)?.utf16.map({ $0 }),
                  !text.isEmpty else { continue }
            var found = -1
            var i = cursor
            while text.count <= value.count - i {
                guard budget.hasTime() else { return .none }
                if value[i..<i + text.count].elementsEqual(text) { found = i; break }
                if value[i] != 0x0A { break }
                i += 1
            }
            if found < 0 { return .none }
            let gap = found - cursor
            if gap > 0 {
                if let previous, previous.parent == parent, previous.index + 1 == index {
                    start += gap
                } else if target != nil {
                    boundaryAfterTarget = true
                    break
                }
            }
            if target != nil { leafAfterTarget = true }
            if target == nil, offset >= start, offset < start + text.count {
                target = (leaf, offset - start, offset == start + text.count - 1, found + text.count)
            }
            start += text.count
            cursor = found + text.count
            previous = (parent, index)
        }
        guard let target, budget.hasTime() else { return .none }
        // AXValue holds a newline after the target's last character that AXSelectedTextRange skips:
        // the caret sits on a block boundary (this also covers a trailing empty line).
        let trailingBoundary = !leafAfterTarget && value[target.valueEnd...].contains(0x0A)
        if target.atEnd, boundaryAfterTarget || trailingBoundary { return .ambiguous }
        var local = CFRange(location: target.local, length: 1)
        guard budget.hasTime(), let rect = bounds(target.leaf, &local),
              budget.hasTime(), usable(rect) else { return .none }
        return .rect(rect)
    }

    private func settable(_ element: AXUIElement, _ name: String) -> Bool {
        var writable = DarwinBoolean(false)
        return AXUIElementIsAttributeSettable(element, name as CFString, &writable) == .success
            && writable.boolValue
    }

    private func describeFocus(app: NSRunningApplication?, enableStatus: String) {
        var lines: [String] = []
        lines.append("app: \(app?.bundleIdentifier ?? "unknown")")
        let secure = IsSecureEventInputEnabled()
        lines.append("secure event input: \(secure)")
        if secure {
            showDiagnosticReport(lines.joined(separator: "\n"))
            return
        }
        if let input = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
           let id = TISGetInputSourceProperty(input, kTISPropertyInputSourceID) {
            lines.append("input source: \(Unmanaged<CFString>.fromOpaque(id).takeUnretainedValue())")
        }
        // Error codes are AXError raw values; 0 is success, -25212 is no value, -25204 cannot complete.
        lines.append("enable attempts: \(enableStatus)")
        var focusedValue: CFTypeRef?
        let systemStatus = AXUIElementCopyAttributeValue(
            system, kAXFocusedUIElementAttribute as CFString, &focusedValue)
        lines.append("system-wide focus: \(systemStatus.rawValue)")
        if focusedValue == nil, let app {
            let appStatus = AXUIElementCopyAttributeValue(
                AXUIElementCreateApplication(app.processIdentifier),
                kAXFocusedUIElementAttribute as CFString, &focusedValue)
            lines.append("app focus: \(appStatus.rawValue)")
        }
        if let focused = focusedValue, CFGetTypeID(focused) == AXUIElementGetTypeID() {
            var element = focused as! AXUIElement
            if attribute(element, kAXSubroleAttribute) as? String == kAXSecureTextFieldSubrole as String {
                lines.append("focused element: secure text field")
                showDiagnosticReport(lines.joined(separator: "\n"))
                return
            }
            if let hidden = fieldHidden(in: element) {
                lines.append("focus reported on: \(attribute(element, kAXRoleAttribute) as? String ?? "none") (field found from the caret)")
                element = hidden
            }
            lines.append("role: \(attribute(element, kAXRoleAttribute) as? String ?? "none")")
            let subrole = attribute(element, kAXSubroleAttribute) as? String
            lines.append("subrole: \(subrole ?? "none")")
            if subrole == kAXSecureTextFieldSubrole as String {
                showDiagnosticReport(lines.joined(separator: "\n"))
                return
            }
            var marked: CFTypeRef?
            let markedStatus = AXUIElementCopyAttributeValue(
                element, "AXTextInputMarkedRange" as CFString, &marked)
            var names: CFArray?
            AXUIElementCopyAttributeNames(element, &names)
            let listed = (names as? [String])?.contains("AXTextInputMarkedRange") == true
            var markedRange = CFRange()
            let rangeDescription = marked.flatMap { value -> String? in
                guard CFGetTypeID(value) == AXValueGetTypeID(),
                      AXValueGetValue(value as! AXValue, .cfRange, &markedRange) else { return nil }
                return " location \(markedRange.location), length \(markedRange.length)"
            }
            lines.append("marked range: \(markedStatus.rawValue)\(rangeDescription ?? ""), listed \(listed), reads as \(markedText(element))")
            // Marked text often carries an underline in the attributed string, even where the
            // marked range is not exposed.
            if let all = attribute(element, kAXNumberOfCharactersAttribute) as? Int, all > 0 {
                var tail = CFRange(location: max(0, all - 8), length: min(8, all))
                var styled: CFTypeRef?
                if let range = AXValueCreate(.cfRange, &tail),
                   AXUIElementCopyParameterizedAttributeValue(
                       element, kAXAttributedStringForRangeParameterizedAttribute as CFString,
                       range, &styled) == .success,
                   let string = styled as? NSAttributedString {
                    var runs: [String] = []
                    string.enumerateAttributes(in: NSRange(location: 0, length: string.length)) { attrs, r, _ in
                        let keys = attrs.keys.map(\.rawValue).filter { !$0.contains("Font") && !$0.contains("Color") }
                        runs.append("\(r.location)+\(r.length)[\(keys.sorted().joined(separator: ","))]")
                    }
                    lines.append("tail attributes: \(runs.joined(separator: " "))")
                } else {
                    lines.append("tail attributes: unavailable")
                }
            }
            lines.append("value settable: \(settable(element, kAXValueAttribute))")
            lines.append("selected text settable: \(settable(element, kAXSelectedTextAttribute))")
            let text = attribute(element, kAXValueAttribute) as? String
            lines.append("value length (UTF-16): \(text.map { String($0.utf16.count) } ?? "unreadable")")
            var range = CFRange()
            if let selected = attribute(element, kAXSelectedTextRangeAttribute),
               CFGetTypeID(selected) == AXValueGetTypeID(),
               AXValueGetValue(selected as! AXValue, .cfRange, &range) {
                lines.append("selection: location \(range.location), length \(range.length)")
                var current = range
                let zero = bounds(element, &current)
                lines.append("caret rect (zero-length range): \(zero.map { "\($0)" } ?? "unavailable")")
                var via = zero.flatMap { usable($0) ? "zero-length range" : nil }
                if range.location > 0 {
                    var previous = CFRange(location: range.location - 1, length: 1)
                    let before = bounds(element, &previous)
                    lines.append("previous character rect: \(before.map { "\($0)" } ?? "unavailable")")
                    if via == nil, let before, usable(before) { via = "previous character" }
                    // Chrome returns an empty rect for contenteditable; its text leaves answer instead.
                    if via == nil {
                        switch leafBounds(element, offset: range.location - 1) {
                        case .rect(let leaf):
                            lines.append("previous character rect (text leaf): \(leaf)")
                            via = "text leaf"
                        case .ambiguous:
                            via = "ambiguous (block boundary)"
                        case .none:
                            break
                        }
                    }
                }
                if (via == nil || via == "ambiguous (block boundary)"), range.length == 0,
                   let markerRect = webEditorCaret(element) {
                    lines.append("caret rect (text marker): \(markerRect)")
                    via = "text marker"
                }
                lines.append("caret rect usable via: \(via ?? "none")")
            } else {
                lines.append("selection: unreadable")
            }
            var chain: [String] = []
            var parent = attribute(element, kAXParentAttribute)
            while chain.count < 8, let value = parent, CFGetTypeID(value) == AXUIElementGetTypeID() {
                let node = value as! AXUIElement
                chain.append(attribute(node, kAXRoleAttribute) as? String ?? "?")
                parent = attribute(node, kAXParentAttribute)
            }
            lines.append("parents: \(chain.joined(separator: " > "))")
        } else {
            lines.append("focused element: none")
        }
        showDiagnosticReport(lines.joined(separator: "\n"))
    }

    private func showDiagnosticReport(_ summary: String) {
        let alert = NSAlert()
        alert.messageText = diagnosticText("diagnoseInputTitle")
        alert.informativeText = diagnosticText("diagnoseInputReport")
        alert.addButton(withTitle: diagnosticText("diagnoseInputCopy"))
        let close = alert.addButton(withTitle: diagnosticText("diagnoseInputClose"))
        close.keyEquivalent = "\r"
        alert.buttons[0].keyEquivalent = ""

        let scroll = NSTextView.scrollableTextView()
        scroll.frame = NSRect(x: 0, y: 0, width: 440, height: 210)
        if let details = scroll.documentView as? NSTextView {
            details.string = summary
            details.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            details.isEditable = false
        }
        alert.accessoryView = scroll
        NSApp.activate(ignoringOtherApps: true)
        if alert.runModal() == .alertFirstButtonReturn {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(summary, forType: .string)
        }
    }

    private func report(_ message: String) {
        let alert = NSAlert()
        alert.messageText = "Tsuzuki"
        alert.informativeText = message
        alert.runModal()
    }

    /// Text that an input method may still be composing in a field that does not report it.
    private var composition = CompositionTracker<AXUIElement>(same: { CFEqual($0, $1) })

    /// Called for every key down, before the app and its input method see it.
    private func trackComposition(_ event: CGEvent, key: Int64) {
        var length = 0
        var chars = [UniChar](repeating: 0, count: 4)
        event.keyboardGetUnicodeString(maxStringLength: 4, actualStringLength: &length, unicodeString: &chars)
        let press = KeyPress(
            keyCode: key,
            typedByTsuzuki: event.getIntegerValueField(.eventSourceUserData) == typedTextMarker,
            commandOrControl: !event.flags.intersection([.maskCommand, .maskControl]).isEmpty,
            firstUnit: length > 0 ? chars[0] : nil)
        composition.keyDown(press, inputMethodActive: inputMethodActive) { [system] in
            guard let app = NSWorkspace.shared.frontmostApplication,
                  focusReadable(secureInput: IsSecureEventInputEnabled(), bundleIdentifier: app.bundleIdentifier,
                                windowTitle: { focusedWindowTitle(app) }),
                  let element = focusedElement(system, app: app),
                  !onSensitiveSite(element, app: app, windowTitle: { focusedWindowTitle(app) })
            else { return nil }
            return (element, markedText(element), { fieldText(element) })
        }
    }

    /// When each app was last asked to expose its full accessibility tree, by process.
    private var wokenApps: [pid_t: TimeInterval] = [:]

    /// Some apps describe their text fields only after an assistive app asks, by setting
    /// AXEnhancedUserInterface (VoiceOver's signal) or, for Electron, AXManualAccessibility; they
    /// take effect even where the call returns an error. Until then Keynote and Pages report their
    /// canvas, a scroll area holding nothing but scroll bars, as the focused element while text is
    /// being edited, and Chromium reports no focused element inside a web page. Ask only in those
    /// two cases, and again only as `mayAskToWake` allows.
    private func wakeAccessibility(of app: NSRunningApplication, focus: AXUIElement?) {
        let pid = app.processIdentifier
        let now = ProcessInfo.processInfo.systemUptime
        guard mayAskToWake(lastAsked: wokenApps[pid], now: now, hasFocus: focus != nil) else { return }
        let roles = focus.map { focus in
            (role: attribute(focus, kAXRoleAttribute) as? String,
             childRoles: (attribute(focus, kAXChildrenAttribute) as? [AXUIElement])?
                .map { attribute($0, kAXRoleAttribute) as? String })
        }
        guard shouldWakeAccessibility(focus: roles, isChromium: { isChromium(app) }) else { return }
        wokenApps[pid] = now
        let element = AXUIElementCreateApplication(pid)
        AXUIElementSetAttributeValue(element, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
        if focus == nil {
            AXUIElementSetAttributeValue(element, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        }
    }

    /// Whether the app includes Chromium directly or through WebView2.
    private func isChromium(_ app: NSRunningApplication) -> Bool {
        guard let frameworks = app.bundleURL?.appendingPathComponent("Contents/Frameworks").path,
              let names = try? FileManager.default.contentsOfDirectory(atPath: frameworks) else { return false }
        return isChromiumFrameworks(names)
    }

    private func snapshot(accessibilityChecked: Bool = false) -> Field? {
        skipReason = nil
        guard let current = readField(accessibilityChecked: accessibilityChecked) else { return nil }
        guard checkedCaretSnapshotRect(current.caret) != nil else {
            skipReason = "invalid-caret-geometry"
            return nil
        }
        return current
    }

    private func readField(accessibilityChecked: Bool) -> Field? {
        guard accessibilityChecked || AXIsProcessTrusted(), let app = NSWorkspace.shared.frontmostApplication,
              focusReadable(secureInput: IsSecureEventInputEnabled(), bundleIdentifier: app.bundleIdentifier,
                                windowTitle: { focusedWindowTitle(app) })
        else { return nil }
        guard let focus = rawFocusedElement(system, app: app) else {
            wakeAccessibility(of: app, focus: nil)
            skipReason = "focus-unavailable"
            return nil
        }
        if onSensitiveSite(focus, app: app, windowTitle: { focusedWindowTitle(app) }) {
            skipReason = "sensitive-site"
            return nil
        }
        let element = fieldHidden(in: focus) ?? focus
        wakeAccessibility(of: app, focus: element)
        // With an input method (Japanese, for one) completion runs only while nothing is being
        // composed. Fields that do not say so are judged from the keys typed into them.
        guard !composition.blocksCompletion(
            inputMethodActive: inputMethodActive(), element: element,
            marked: { markedText(element) }, text: { fieldText(element) })
        else {
            skipReason = "composing"
            return nil
        }
        var pid: pid_t = 0
        guard AXUIElementGetPid(element, &pid) == .success, pid == app.processIdentifier else { return nil }
        if isWebArea(element) {
            let reader = WebAreaReader(element: element)
            return readWebArea(reader).map {
                Field(element: element, text: $0.text, offset: $0.offset, caret: $0.caret) {
                    reader.selectedMarkers.flatMap { styledCharacter(reader, at: $0.start) }
                }
            }
        }
        guard isCompletionTarget(element), isWritable(element),
              let text = attribute(element, kAXValueAttribute) as? String,
              let selected = attribute(element, kAXSelectedTextRangeAttribute),
              CFGetTypeID(selected) == AXValueGetTypeID() else { return nil }
        var range = CFRange()
        guard AXValueGetValue(selected as! AXValue, .cfRange, &range),
              let sel = collapsedCaret(textLength: text.utf16.count, location: range.location, length: range.length)
        else { return nil }
        // The caret may be anywhere: the text after it goes to the engine, which completes only
        // where the rest of the caret's line is blank. `sel` counts as AX ranges do; `end` is the
        // same place in `text`, which can hold extra line breaks.
        guard let end = valueOffset(element, text: text, selection: sel) else {
            skipReason = "invalid-caret-metadata"
            return nil
        }
        let hidden = !CFEqual(focus, element)
        if !hidden, let line = trailingEmptyLine(text: text, offset: end),
           let caret = emptyWebLineCaret(element, placeholder: line.placeholder) {
            return Field(element: element, text: text, offset: line.offset, caret: caret,
                         insertAtKeyboardCaret: true, skipFollowingLinePlaceholder: line.placeholder) {
                styledCharacter(element, at: sel)
            }
        }
        // A hidden field's own rects are not where its text shows: Muse's answers empty ones while
        // it is empty and ones near the top of the window once it has text.
        let markers = hidden ? MarkerCaret(element) : nil
        let caret = valueFieldCaret(previous: unit(before: end, in: text), bounds: markers?.bounds ?? CaretBounds(
            previousCharacter: {
                var last = CFRange(location: sel - 1, length: 1)
                return characterRect(direct: bounds(element, &last)) {
                    if case .rect(let leaf) = self.leafBounds(element, offset: sel - 1) { return leaf }
                    return nil
                }
            },
            collapsed: {
                var zero = CFRange(location: sel, length: 0)
                return bounds(element, &zero)
            },
            firstCharacter: {
                var first = CFRange(location: 0, length: 1)
                return bounds(element, &first)
            },
            fieldTop: { elementTop(element) })) ?? (hidden ? nil :
                webEditorCaret(element) ?? nativeSoftLineCaret(element, text: text, offset: end))
        guard let caret else {
            skipReason = "no-caret"
            return nil
        }
        return Field(element: element, text: text, offset: end, caret: caret) {
            // As for the caret, a hidden field's own answers do not describe what shows.
            if let markers { return styledCharacter(markers.reader, at: markers.marker) }
            return styledCharacter(element, at: sel)
        }
    }

    /// Reports a change of the field (text, caret or focus) to the engine, which then restarts its
    /// idle wait. Typing is reported by the key handler as well, so this mainly catches the mouse
    /// and programmatic changes.
    private func poll() {
        guard AXIsProcessTrusted() else {
            stopCompletionForMissingAccessibility()
            return
        }
        let focusChanged = trackFieldStatus()
        guard let tap, CGEvent.tapIsEnabled(tap: tap), let current = snapshot(accessibilityChecked: true) else {
            logState("no-field" + (skipReason.map { " reason=\($0)" } ?? ""), state: "field")
            if field != nil { engine?.dismiss() }
            reset()
            return
        }
        if stateLog.isOn, let caret = checkedCaretSnapshotRect(current.caret) {
            logState("field role=\(attribute(current.element, kAXRoleAttribute) as? String ?? "-") "
                + "length=\(current.text.utf16.count) offset=\(current.offset) "
                + "caret=\(caret.x),\(caret.y),\(caret.width),\(caret.height)",
                state: "field")
        }
        if field?.matches(current) != true {
            let movedOnScreen = field?.sameInsertionPoint(as: current) == true
            field = current
            // AX scroll actions can move an unchanged caret without a scroll-wheel event.
            if movedOnScreen {
                leftTyping()
                return
            }
            // A click or a scroll moves the caret too; that must not bring a suggestion back.
            // Nor must a change of focus (Cmd+Tab): the icon is gray until the next key.
            // Nor what an app does on Esc (cancelling a composition, clearing a search field).
            if awaitingKey || pointer.isAway || focusChanged { engine?.dismiss() } else { engine?.activity(kind: .caretMoved) }
        }
    }

    /// The shell-side half of the engine's capture: the same field as `snapshot()`, as an
    /// InputSnapshot. The caret is converted to integers in the same coordinate system as AX.
    fileprivate func capture(wantImage: Bool) -> (InputSnapshot, WindowCapture.Target?)? {
        guard let current = snapshot(), let caret = checkedCaretSnapshotRect(current.caret)
        else { return nil }
        let target: WindowCapture.Target?
        if wantImage {
            target = WindowCapture.target(of: current.element) { app in
                webBrowsers.contains(app.bundleIdentifier ?? "") || self.isChromium(app)
            }
        } else {
            target = nil
        }
        let (before, after) = splitAtCaret(current.text, offset: current.offset)
        return (InputSnapshot(
            before: before,
            after: current.skipFollowingLinePlaceholder ? String(after.dropFirst()) : after,
            hasSelection: false,
            caret: Rect(x: caret.x, y: caret.y, width: caret.width, height: caret.height),
            direction: .leftToRight,
            suggestedMaxChars: wantImage ? suggestionBudget(current: current, before: before) : nil,
            image: nil), target)
    }

    fileprivate func insert(_ text: String) -> InsertResult {
        var pid: pid_t = 0
        guard let field, let app = NSWorkspace.shared.frontmostApplication,
              focusReadable(secureInput: IsSecureEventInputEnabled(), bundleIdentifier: app.bundleIdentifier,
                                windowTitle: { focusedWindowTitle(app) }),
              let focused = focusedElement(system, app: app), CFEqual(field.element, focused),
              !onSensitiveSite(focused, app: app, windowTitle: { focusedWindowTitle(app) }),
              AXUIElementGetPid(focused, &pid) == .success, pid == app.processIdentifier else {
            return .failed(message: "The focused field changed.")
        }
        let target = FocusedField(element: focused) { self.typeText($0, to: pid) }
        let inserted = field.insertAtKeyboardCaret ? target.type(text) : insertText(text, into: target)
        return inserted ? .inserted : .failed(message: "The field refused the text.")
    }

    /// Posts the whole text as one key press that carries it as Unicode. The key code is unused
    /// by the receiver. Splitting the text over several presses lets a web editor move its caret
    /// between them (Gmail does), which scrambles the text.
    private func typeText(_ text: String, to pid: pid_t) -> Bool {
        let source = CGEventSource(stateID: .hidSystemState)
        let units = Array(text.utf16)
        guard pid == NSWorkspace.shared.frontmostApplication?.processIdentifier else { return false }
        guard let down = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true),
              let up = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false)
        else { return false }
        // A failed allocation must not post half a key press before returning Tab to the app.
        for event in [down, up] {
            event.flags = []
            event.setIntegerValueField(.eventSourceUserData, value: typedTextMarker)
            units.withUnsafeBufferPointer {
                event.keyboardSetUnicodeString(stringLength: $0.count, unicodeString: $0.baseAddress)
            }
            // Global event routing can lag a focus change. Never type into another app.
            event.postToPid(pid)
        }
        return true
    }

    /// The language of the icon's tooltip and the translated menu items.
    private let language = Locale.preferredLanguages.first ?? "en"
    private lazy var texts = menuTexts(language: language)
    /// When the icon's dots started hopping, while a prediction is pending.
    private var hopStarted: Double?
    private var hopTimer: Timer?
    private var badgeTimer: Timer?
    /// Whether the focus was last seen in a field that can be completed, and in which app.
    private var fieldStatus = FieldStatusTracker()

    /// Draws the menu bar icon from the engine's status, and titles the pause item.
    fileprivate func refreshStatus() {
        guard let button = menuItem?.button else { return }
        guard let view = engine?.status(language: language) else { return }
        logState("icon \(iconStateName(colors: view.colors))", state: "icon")
        button.toolTip = view.tooltip
        drawIcon(colors: view.colors, badge: view.badgeMs > 0 || view.held)
        startItem?.title = startItemTitle(running: timer != nil, paused: view.paused,
                                          pause: texts.pause, resume: texts.resume)
        badgeTimer?.invalidate()
        badgeTimer = nil
        if view.badgeMs > 0 {
            badgeTimer = Timer.scheduledTimer(withTimeInterval: Double(view.badgeMs) / 1000 + 0.05,
                                              repeats: false) { [weak self] _ in self?.refreshStatus() }
        }
    }

    private func drawIcon(colors: [UInt32], badge: Bool) {
        let elapsed = hopStarted.map { ProcessInfo.processInfo.systemUptime - $0 }
        menuItem?.button?.image = StatusIcon.image(colors: colors, elapsed: elapsed, badge: badge)
    }

    /// Starts or stops the icon's hopping dots.
    private func setHopping(_ on: Bool) {
        guard on != (hopTimer != nil) else { return }
        hopTimer?.invalidate()
        hopTimer = nil
        hopStarted = on ? ProcessInfo.processInfo.systemUptime : nil
        if on {
            let timer = Timer(timeInterval: 0.05, repeats: true) { [weak self] _ in
                guard let self, let view = self.engine?.status(language: self.language) else { return }
                self.drawIcon(colors: view.colors, badge: view.badgeMs > 0 || view.held)
            }
            RunLoop.main.add(timer, forMode: .common)
            hopTimer = timer
        }
        refreshStatus()
    }

    /// Tells the status when the focus enters or leaves a field that can be completed. A field
    /// where completion only has to wait (text being composed or selected) still counts.
    /// Returns whether the focus moved to another app or in or out of a field.
    private func trackFieldStatus() -> Bool {
        guard let app = NSWorkspace.shared.frontmostApplication else { return false }
        var hasField = false
        // The title is read at most once, for both checks below.
        var title: String??
        let windowTitle: () -> String? = {
            if title == nil { title = .some(focusedWindowTitle(app)) }
            return title!
        }
        let secureInput = IsSecureEventInputEnabled()
        var hold = privacyHold(bundleIdentifier: app.bundleIdentifier, secureInput: secureInput,
                               windowTitle: windowTitle)
        if hold == nil,
           focusReadable(secureInput: secureInput, bundleIdentifier: app.bundleIdentifier,
                         windowTitle: windowTitle),
           let element = focusedElement(system, app: app) {
            if attribute(element, kAXSubroleAttribute) as? String == kAXSecureTextFieldSubrole as String {
                hold = .passwordField
            } else if onSensitiveSite(element, app: app, windowTitle: windowTitle) {
                hold = .sensitiveSite
            } else if isWebArea(element) {
                // Mail's message body: a web area edited as a whole.
                hasField = webAreaEditable(WebAreaReader(element: element))
            } else {
                hasField = isCompletionTarget(element) && isWritable(element)
            }
        }
        guard fieldStatus.update(pid: app.processIdentifier, hasField: hasField, hold: hold) else { return false }
        engine?.focusStatus(hasField: hasField, held: hold.map(focusHold))
        refreshStatus()
        return true
    }

    fileprivate func display(pending: Bool, caret: Rect, text: String) {
        guard tap != nil else { return }
        hide()
        setHopping(pending)
        logState(pending ? "pending" : "suggestion length=\(text.utf16.count)")
        let rect = CGRect(x: Double(caret.x), y: Double(caret.y),
                          width: Double(caret.width), height: Double(caret.height))
        if pending {
            showPending(at: rect)
        } else {
            show(text: text, at: rect)
        }
        suggestionShown = !pending && panel != nil
    }

    /// Why the last `snapshot()` had no field, where the state log can say.
    private var skipReason: String?

    private var pointer = PointerWatch()

    /// Drops the suggestion and turns the icon gray until the next key, as on Windows.
    private func leftTyping() {
        awaitingKey = true
        engine?.dismiss()
        engine?.keyboardStatus(keyboardLast: false)
        DispatchQueue.main.async { [weak self] in self?.refreshStatus() }
    }

    private func handle(_ type: CGEventType, _ event: CGEvent) -> Bool {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            // Check permission outside the event-tap callback before enabling the tap again.
            DispatchQueue.main.async { [weak self] in
                guard let self, let tap = self.tap, !CGEvent.tapIsEnabled(tap: tap) else { return }
                guard AXIsProcessTrusted() else {
                    self.stopCompletionForMissingAccessibility()
                    return
                }
                self.reset()
                self.consumedKey = nil
                CGEvent.tapEnable(tap: tap, enable: true)
            }
            return false
        }

        // Moving the pointer far from where typing happened, or scrolling, leaves the text:
        // a suggestion shown or pending is dropped. This is dismiss, not activity, which would
        // start the wait for another one.
        if type == .mouseMoved || type == .leftMouseDragged || type == .rightMouseDragged {
            let here = event.location
            if pointer.moved(to: (here.x, here.y)) { leftTyping() }
            return false
        }
        if type == .scrollWheel {
            pointer.left()
            leftTyping()
            return false
        }
        // A click commits whatever an input method is composing.
        if type == .leftMouseDown || type == .rightMouseDown || type == .otherMouseDown {
            pointer.left()
            leftTyping()
            composition.reset()
            return false
        }
        let code = event.getIntegerValueField(.keyboardEventKeycode)
        let marker = event.getIntegerValueField(.eventSourceUserData)
        guard let key = KeyboardTapKey(code: code, marker: marker, demoInputEnabled: demoInputEnabled) else {
            return false
        }
        let modifiers = event.flags.intersection([.maskCommand, .maskControl, .maskAlternate, .maskShift])
        let repeated = event.getIntegerValueField(.keyboardEventAutorepeat) != 0
        // The demo Tab can only accept a visible suggestion. It cannot start a request.
        if key.isDemoTab, key != consumedKey {
            guard consumedKey == nil, type == .keyDown, suggestionShown, modifiers.isEmpty, !repeated else {
                return false
            }
        }
        if key.isDemoText {
            guard type == .keyDown, modifiers.isEmpty, !repeated else { return false }
            var length = 0
            var firstUnit: UniChar = 0
            event.keyboardGetUnicodeString(maxStringLength: 1, actualStringLength: &length, unicodeString: &firstUnit)
            guard length > 0 else { return false }
            logState("demo text key")
        }
        // Repeats of a key taken here (a held Esc) are not typing.
        if type == .keyDown, key != consumedKey {
            awaitingKey = false
            pointer.typed(at: (event.location.x, event.location.y))
            engine?.keyboardStatus(keyboardLast: true)
            DispatchQueue.main.async { [weak self] in self?.refreshStatus() }
        }

        // Tagged text carries committed Unicode and does not begin an IME composition.
        if type == .keyDown, !key.isDemoText { trackComposition(event, key: code) }
        if key == consumedKey {
            if type == .keyUp { consumedKey = nil }
            return true
        }
        guard type == .keyDown else { return false }
        let visible = suggestionShown

        if visible, modifiers.isEmpty, code == 53 || code == KeyboardTapKey.tabCode {
            var fieldPid: pid_t = 0
            guard let field, AXUIElementGetPid(field.element, &fieldPid) == .success,
                  fieldPid == NSWorkspace.shared.frontmostApplication?.processIdentifier else {
                engine?.dismiss()
                return false
            }
            if code == 53 {
                // Esc: the icon is gray until the next key, as after a click.
                leftTyping()
                consumedKey = key
                return true
            }
            // Tab: insert only into the field the suggestion was made for.
            guard !repeated,
                  let current = snapshot(), field.matches(current),
                  engine?.accept() != nil else {
                logState(key.isDemoTab ? "tab rejected source=demo" : "tab rejected")
                engine?.dismiss()
                return false
            }
            logState(key.isDemoTab ? "tab accepted source=demo" : "tab accepted")
            consumedKey = key
            return true
        }
        // Esc with nothing shown (or a suggestion still pending) goes to the app, which may close
        // a dialog; it is not typing, so no suggestion starts and the icon turns gray until the next key.
        if code == 53, modifiers.isEmpty {
            leftTyping()
            return false
        }
        // Any other key changes the field or the caret, so the engine restarts its idle wait.
        engine?.activity(kind: .input)
        return false
    }

    /// Only fold into rows already known to belong to the editor, using the same geometry
    /// for the request budget and the final drawing.
    private func wrapLayout(field: Field?, caret: CGRect, area: CGRect, lineHeight: CGFloat)
        -> (lines: Int, indent: CGFloat, spacing: CGFloat, padded: Bool) {
        guard let field, field.offset == field.text.utf16.count, area.height > 0 else {
            return (1, 0, 0, false)
        }
        var first = CFRange(location: 0, length: 1)
        guard let start = (characterRect(direct: bounds(field.element, &first)) {
            if case .rect(let leaf) = self.leafBounds(field.element, offset: 0) { return leaf }
            return nil
        }) else { return (1, 0, 0, false) }
        let padded = start.minX - area.minX >= 2
        let step = suggestionLineStep(start: start, top: area.minY, lineHeight: lineHeight,
                                      horizontalInset: start.minX - area.minX)
        let lines = suggestionLines(caret: caret, start: start, left: area.minX,
                                    bottom: area.maxY, lineHeight: step)
        return lines > 1 ? (lines, caret.minX - start.minX, step - lineHeight, padded) : (1, 0, 0, padded)
    }

    private func suggestionBudget(current: Field, before: String) -> UInt32? {
        guard let primary = NSScreen.screens.first, let frame = fieldFrame(of: current.element) else { return nil }
        let caret = current.caret
        let area = visibleField(at: caret, primary: primary, knownFrame: frame)
        guard !area.isNull, area.width.isFinite, area.height.isFinite,
              area.maxX >= caret.minX, area.minX <= caret.minX else { return nil }
        let desc = fieldFont(current.style())
        let font = suggestionFont(desc, caret: caret)
        let sample = suggestionBudgetSample(before: before)
        let scale = desc.useWebFallback ? webWidthScale(sample, font: font, caret: caret, current: current) : 1
        let sampleWidth = (sample as NSString).size(withAttributes: [.font: font]).width * scale
        let lineHeight = min(NSLayoutManager().defaultLineHeight(for: font), caret.height)
        let layout = wrapLayout(field: current, caret: caret, area: area, lineHeight: lineHeight)
        let width = area.maxX - caret.minX
        let total = width + CGFloat(layout.lines - 1) * (width + layout.indent)
        return estimateSuggestionBudget(width: Double(total), sampleWidth: Double(sampleWidth),
                                        sampleChars: UInt32(sample.unicodeScalars.count))
    }

    private func show(text: String, at caret: CGRect) {
        guard let primary = NSScreen.screens.first else { return }
        let description = fieldFont(field?.style())
        let font = suggestionFont(description, caret: caret)
        let area = visibleField(at: caret, primary: primary)
        guard !area.isNull else { return }
        let width = area.maxX - caret.minX
        let scale = description.useWebFallback ? webWidthScale(text, font: font, caret: caret) : 1
        let naturalHeight = NSLayoutManager().defaultLineHeight(for: font)
        let lineHeight = min(naturalHeight, caret.height)
        func measure(_ value: String) -> CGFloat {
            ceil((value as NSString).size(withAttributes: [.font: font]).width * scale)
        }
        let naturalWidth = measure(text)
        guard width >= 0 else { return }
        let layout = naturalWidth > width ? wrapLayout(field: field, caret: caret, area: area, lineHeight: lineHeight) : (lines: 1, indent: CGFloat(0), spacing: CGFloat(0), padded: false)
        let (lines, indent, spacing, padded) = layout
        // Do not offer a candidate that would show only an ellipsis at the cell boundary.
        if lines == 1 && width < naturalWidth && width < measure(String(text.prefix(2)) + "…") {
            return
        }
        let style = NSMutableParagraphStyle()
        style.firstLineHeadIndent = indent / scale
        style.lineSpacing = spacing
        style.minimumLineHeight = lineHeight
        style.maximumLineHeight = lineHeight
        style.lineBreakMode = lines == 1 ? .byTruncatingTail : .byWordWrapping
        let string = NSAttributedString(string: text, attributes: [
            .font: font, .foregroundColor: NSColor(white: 0.5, alpha: 1), .paragraphStyle: style
        ])
        let height = lineHeight * CGFloat(lines) + spacing
        let frame = NSRect(x: caret.minX - indent,
                           y: primary.frame.maxY - caret.midY + lineHeight / 2 - height,
                           width: min(width, naturalWidth) + indent, height: height)
        let view = SuggestionView(frame: NSRect(origin: .zero, size: frame.size))
        view.text = string
        view.widthScale = scale
        view.useWebFallback = description.useWebFallback && !padded
        present(view, in: frame)
    }

    private func webWidthScale(_ text: String, font: NSFont, caret: CGRect, current: Field? = nil) -> CGFloat {
        guard text.utf8.allSatisfy({ (32...126).contains($0) }), let field = current ?? field,
              let sample = latinSample(in: field.text, offset: field.offset) else { return 1 }
        // Chromium may expose character bounds only on the static text leaf.
        let offset = field.offset - sample.utf16.count
        var range = CFRange(location: offset, length: 1)
        let start = characterRect(direct: bounds(field.element, &range)) {
            if case .rect(let leaf) = self.leafBounds(field.element, offset: offset) { return leaf }
            return nil
        }
        guard let start, start.width > 0 else { return 1 }
        let width = (sample as NSString).size(withAttributes: [.font: font]).width
        return suggestionWidthScale(start: start, caret: caret, naturalWidth: width)
    }

    private func fieldFont(_ style: NSAttributedString?) -> FieldFont {
        let described = style.flatMap {
            $0.attribute(NSAttributedString.Key("AXFont"), at: 0, effectiveRange: nil) as? [String: Any]
        }
        return FieldFont(
            name: described?["AXFontName"] as? String,
            family: described?["AXFontFamily"] as? String,
            size: (described?["AXFontSize"] as? NSNumber).map { CGFloat($0.doubleValue) })
    }

    private func suggestionFont(_ font: FieldFont, caret: CGRect) -> NSFont {
        // A face of the system font has a private name (".SFNS-Bold") that cannot be asked for.
        let named = font.name.flatMap { $0.hasPrefix(".") ? nil : NSFont(name: $0, size: 12) }
            ?? font.family.flatMap { $0.hasPrefix(".") ? nil : NSFont(name: $0, size: 12) }
        let fallback = font.useWebFallback ? NSFont(name: "Helvetica", size: 12) : nil
        let face = named ?? fallback ?? .systemFont(ofSize: 12, weight: font.isBold ? .bold : .regular)
        // Pages exposes document points even when zoomed. Measure a short run in
        // screen coordinates only for fonts with substantial extra leading.
        if let field, let named, named.leading > named.pointSize * 0.25,
           let range = fullWidthSample(in: field.text, offset: field.offset) {
            var sample = CFRange(location: range.lowerBound, length: range.count)
            if let rect = bounds(field.element, &sample),
               let size = measuredEm(rect: rect, count: range.count, caret: caret),
               let scaled = NSFont(descriptor: named.fontDescriptor, size: size) {
                return scaled
            }
        }
        let size = suggestionFontSize(
            reported: font.size, naturalLineRatio: (face.ascender - face.descender) / face.pointSize,
            caretHeight: caret.height)
        return NSFont(descriptor: face.fontDescriptor, size: size) ?? .systemFont(ofSize: size)
    }

    /// The pending dots at the caret, as tall as its line.
    private func showPending(at caret: CGRect) {
        guard let primary = NSScreen.screens.first else { return }
        let box = PendingDots.viewBox
        let area = visibleField(at: caret, primary: primary)
        guard !area.isNull else { return }
        let scale = min(max(caret.height, PendingDots.minimumLine) / box.height,
                        (area.maxX - caret.minX) / box.width)
        guard scale > 0 else { return }
        let frame = NSRect(x: caret.minX, y: primary.frame.maxY - caret.minY - box.height * scale,
                           width: box.width * scale, height: box.height * scale)
        let dots = PendingDots(frame: NSRect(origin: .zero, size: frame.size))
        present(dots, in: frame)
        dots.startAnimating()
    }

    /// In AX coordinates. Without field bounds only the current line is safe.
    private func visibleField(at caret: CGRect, primary: NSScreen, knownFrame: CGRect? = nil) -> CGRect {
        let point = NSPoint(x: caret.minX, y: primary.frame.maxY - caret.midY)
        let screen = NSScreen.screens.first { $0.frame.contains(point) } ?? primary
        var visible = screen.visibleFrame
        visible.origin.y = primary.frame.maxY - visible.maxY
        guard let frame = knownFrame ?? field.flatMap({ fieldFrame(of: $0.element) }) else {
            visible.size.height = 0
            return visible
        }
        return visible.intersection(frame)
    }

    /// Shows a view in a click-through panel above other windows.
    private func present(_ view: NSView, in frame: NSRect) {
        let window = NSPanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel],
                             backing: .buffered, defer: false)
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = false
        window.ignoresMouseEvents = true
        window.level = .floating
        window.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
        window.contentView = view
        window.orderFrontRegardless()
        panel = window
    }

    fileprivate func hide() {
        if suggestionShown { logState("suggestion-removed") }
        setHopping(false)
        panel?.orderOut(nil)
        panel = nil
        suggestionShown = false
    }

    private func reset() {
        hide()
        field = nil
    }
}

/// Draw directly at the caret without NSTextFieldCell's horizontal text inset.
private final class SuggestionView: NSView {
    var text = NSAttributedString()
    var useWebFallback = false
    var widthScale: CGFloat = 1
    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        // Subpixel smoothing thickens strokes on a transparent panel.
        if useWebFallback { NSGraphicsContext.current?.cgContext.setAllowsFontSmoothing(false) }
        NSGraphicsContext.current?.cgContext.scaleBy(x: widthScale, y: 1)
        var layout = bounds
        layout.size.width /= widthScale
        text.draw(with: layout, options: [.usesLineFragmentOrigin, .usesFontLeading, .truncatesLastVisibleLine])
    }
}

/// The focused field as inserting sees it.
private struct FocusedField: InsertionTarget {
    let element: AXUIElement
    let typer: (String) -> Bool

    var isWebArea: Bool { attribute(element, kAXRoleAttribute) as? String == AXName.webArea }

    func value() -> String? { attribute(element, kAXValueAttribute) as? String }

    func setSelectedText(_ text: String) -> Bool {
        AXUIElementSetAttributeValue(element, kAXSelectedTextAttribute as CFString, text as CFString) == .success
    }

    func type(_ text: String) -> Bool { typer(text) }
}

/// Runs `body` on the main thread for both worker callbacks and callbacks made directly by the guide.
func onMain<T>(_ body: () -> T) -> T {
    Thread.isMainThread ? body() : DispatchQueue.main.sync(execute: body)
}

/// The engine's view of the shell. Display callbacks are only queued to the main thread and never
/// call back into the engine, because the core invokes them while holding its state lock.
private final class Host: HostCallbacks {
    private weak var owner: Prototype?

    init(owner: Prototype) { self.owner = owner }

    /// Reads the field on the main thread, then captures its window on the engine's thread, so
    /// the wait for the screenshot does not hold up the UI.
    func capture(wantImage: Bool) -> InputSnapshot? {
        guard var (snapshot, target) = onMain({ owner?.capture(wantImage: wantImage) }) else { return nil }
        if wantImage, let target, let image = WindowCapture.capture(target) {
            // Without OCR results (`ocr` nil) the core does not send the image.
            snapshot.image = WindowImage(
                jpeg: image.jpeg, ocr: image.ocr.map(ocrLines), textAngle: image.ocr?.textAngle)
        }
        return snapshot
    }

    func insert(text: String) -> InsertResult {
        onMain { owner?.insert(text) ?? .failed(message: "The shell is gone.") }
    }

    func showPending(caret: Rect) {
        DispatchQueue.main.async { [weak owner] in owner?.display(pending: true, caret: caret, text: "") }
    }

    func showSuggestion(caret: Rect, text: String, direction: TextDirection) {
        DispatchQueue.main.async { [weak owner] in owner?.display(pending: false, caret: caret, text: text) }
    }

    func hide() {
        DispatchQueue.main.async { [weak owner] in owner?.hide() }
    }

    func statusChanged() {
        DispatchQueue.main.async { [weak owner] in owner?.refreshStatus() }
    }

    func notify(notice: Notice) {
        // Only the kind is logged; messages and field text stay out of the log.
        let kind = String(String(describing: notice).prefix { $0 != "(" })
        NSLog("Tsuzuki notice: %@", kind)
        let card = cardNotice(for: notice)
        DispatchQueue.main.async { [weak owner] in
            owner?.refreshStatus()
            if let card { owner?.showCard(card) }
        }
    }

    /// The notices that need the user, as cards (the same set as on Windows). The others show in
    /// the icon only.
    private func cardNotice(for notice: Notice) -> CardNotice? {
        switch notice {
        case .rateLimited: return .rateLimited
        case .creditsExhausted: return .creditsExhausted
        case .signInRequired: return .signInRequired
        case .usageLimitReached: return .usageLimitReached
        case .apiKeyMissing: return .apiKeyMissing
        case .responseFiltered: return .responseFiltered
        case .responseRefused: return .responseRefused
        case .responseStopped: return .responseStopped
        case .noCandidate: return .noCandidate
        case .requestTimedOut: return .requestTimedOut
        default: return nil
        }
    }

    // API keys live in the Keychain. The account is the endpoint URL the core passes in. Neither
    // keys nor accounts are logged.
    private func query(_ key: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "org.tsuzuki.lab",
         kSecAttrAccount as String: key]
    }

    private func message(_ status: OSStatus) -> String {
        "Keychain error \(status): \(SecCopyErrorMessageString(status, nil) as String? ?? "unknown")"
    }

    func secretGet(key: String) -> String? {
        var item: CFTypeRef?
        let request = query(key).merging(
            [kSecReturnData as String: true, kSecMatchLimit as String: kSecMatchLimitOne]) { $1 }
        guard SecItemCopyMatching(request as CFDictionary, &item) == errSecSuccess,
              let data = item as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    func secretSet(key: String, value: String) -> String? {
        let data = Data(value.utf8)
        let updated = SecItemUpdate(
            query(key) as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if updated == errSecSuccess { return nil }
        guard updated == errSecItemNotFound else { return message(updated) }
        let added = SecItemAdd(
            query(key).merging([kSecValueData as String: data]) { $1 } as CFDictionary, nil)
        return added == errSecSuccess ? nil : message(added)
    }

    func secretDelete(key: String) -> String? {
        let status = SecItemDelete(query(key) as CFDictionary)
        return status == errSecSuccess || status == errSecItemNotFound ? nil : message(status)
    }
}

/// Hold a per-user lock across all copies of the app, including launches outside Launch Services.
private func acquireInstanceLock() throws -> FileHandle? {
    let support = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                              appropriateFor: nil, create: true)
    let directory = support.appendingPathComponent("Tsuzuki", isDirectory: true)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    let path = directory.appendingPathComponent(".instance.lock").path
    let fd = open(path, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, 0o600)
    guard fd >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
        let error = errno
        if error == EWOULDBLOCK { return nil }
        throw NSError(domain: NSPOSIXErrorDomain, code: Int(error))
    }
    // Keep the file at the same path when the process exits. The kernel releases the lock.
    return file
}

private func runApplication() throws {
    guard let lock = try acquireInstanceLock() else { return }
    let identifier = Bundle.main.bundleIdentifier ?? "org.tsuzuki.lab"
    // Copies released before the lock was added are still discoverable via their bundle ID.
    if NSRunningApplication.runningApplications(withBundleIdentifier: identifier).contains(where: {
        $0.processIdentifier != getpid() && $0.isFinishedLaunching && !$0.isTerminated
    }) { return }

    let application = NSApplication.shared
    let prototype = Prototype()
    application.setActivationPolicy(.accessory)
    application.delegate = prototype
    withExtendedLifetime((lock, prototype)) { application.run() }
}

do {
    try runApplication()
} catch {
    NSLog("Tsuzuki could not lock its application directory: %@", error.localizedDescription)
    exit(EXIT_FAILURE)
}

/// The OCR lines in the form the core takes.
private func ocrLines(_ recognition: Recognition) -> [OcrLine] {
    recognition.lines.map { line in
        OcrLine(text: line.text, words: line.words.map { word in
            OcrWord(text: word.text, bounds: Rect(
                x: word.bounds.x, y: word.bounds.y, width: word.bounds.width, height: word.bounds.height))
        })
    }
}
