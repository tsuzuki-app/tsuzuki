import CoreGraphics
import Foundation

// The decisions the macOS shell makes from what accessibility reports, kept apart from the calls
// that read it so that they can be tested without an app, a window or the Accessibility grant
// (`swift test` in platforms/macos). main.swift reads the values and passes them in; nothing here
// talks to the system except `Consent`, which reads the user defaults it is given.

// MARK: - Accessibility names

/// The accessibility names the decisions compare against, spelled out so that this file needs no
/// ApplicationServices (a test checks that they match the system's constants).
enum AXName {
    static let textArea = "AXTextArea"
    static let textField = "AXTextField"
    static let comboBox = "AXComboBox"
    static let button = "AXButton"
    static let secureTextField = "AXSecureTextField"
    static let searchField = "AXSearchField"
    static let toolbar = "AXToolbar"
    static let webArea = "AXWebArea"
    static let scrollArea = "AXScrollArea"
    static let scrollBar = "AXScrollBar"
}

// MARK: - Bounded caret fallback

/// Limits work between accessibility calls. An already-running call is still bounded by
/// the system's AX messaging timeout, not by this deadline.
struct CaretTraversalBudget {
    var maxNodes = 1_024
    var maxDepth = 48
    var maxLeaves = 500
    let hasTime: () -> Bool
}

/// Records leaves in document order and keeps each leaf's original sibling index. Never
/// return a partial traversal: caret offsets and block boundaries depend on the whole tree.
func boundedCaretLeaves<Node>(_ root: Node, budget: CaretTraversalBudget,
                              children: (Node) -> [Node], isLeaf: (Node) -> Bool)
    -> [(node: Node, parent: Int, index: Int)]? {
    var visited = 1 // The root needs a children read even though it is not classified.
    var leaves: [(node: Node, parent: Int, index: Int)] = []
    func collect(_ node: Node, id: Int, depth: Int) -> Bool {
        guard budget.hasTime() else { return false }
        let nodes = children(node)
        for (index, child) in nodes.enumerated() {
            guard depth < budget.maxDepth, visited < budget.maxNodes, budget.hasTime()
            else { return false }
            visited += 1
            let childID = visited
            if isLeaf(child) {
                guard leaves.count < budget.maxLeaves else { return false }
                leaves.append((child, id, index))
            } else if !collect(child, id: childID, depth: depth + 1) {
                return false
            }
        }
        return budget.hasTime()
    }
    guard budget.maxNodes > 0, collect(root, id: 1, depth: 0) else { return nil }
    return leaves
}

// MARK: - Which field is completed

/// The least width of a single-line field outside a web page that is completed, in points.
let minimumSingleLineWidth: CGFloat = 200

/// Apps whose input is outside the scope of completion: terminals, IDEs and code editors (which
/// complete code themselves), system utilities, password managers (which show credentials in
/// ordinary fields), and remote desktops and virtual machines (whose windows show another computer).
let excludedApps: Set<String> = Set([
    "com.apple.Terminal", "com.googlecode.iterm2", "dev.warp.Warp-Stable",
    "com.mitchellh.ghostty", "net.kovidgoyal.kitty", "org.alacritty",
    "co.zeit.hyper", "org.tsuzuki.lab",
    // macOS file management, global search, and settings are not writing surfaces.
    "com.apple.finder", "com.apple.Spotlight", "com.apple.systempreferences",
    // IDEs and code editors: Xcode, VS Code, Cursor, Windsurf, Zed, JetBrains IDEs, Android Studio
    // and Sublime Text.
    "com.apple.dt.Xcode", "com.microsoft.VSCode", "com.microsoft.VSCodeInsiders",
    "com.todesktop.230313mzl4w4u92", "com.exafunction.windsurf", "dev.zed.Zed",
    "com.jetbrains.intellij", "com.jetbrains.intellij.ce", "com.jetbrains.pycharm",
    "com.jetbrains.pycharm.ce", "com.jetbrains.WebStorm", "com.jetbrains.CLion",
    "com.jetbrains.rider", "com.jetbrains.goland", "com.jetbrains.rustrover",
    "com.jetbrains.PhpStorm", "com.jetbrains.rubymine", "com.jetbrains.datagrip",
    "com.google.android.studio", "com.sublimetext.4",
    "com.apple.ScreenSharing", "com.microsoft.rdc.macos", "com.parallels.desktop.console",
    "com.vmware.fusion", "com.utmapp.UTM",
]).union(passwordManagerApps)

/// Password managers, which are excluded too. Unlike the other excluded apps, the menu bar icon
/// shows the check and names the reason while one is in front.
let passwordManagerApps: Set<String> = [
    "com.apple.Passwords", "com.apple.keychainaccess", "com.1password.1password",
    "com.bitwarden.desktop", "org.keepassxc.keepassxc",
]

/// Why completion is held back in the frontmost window for privacy, which the menu bar icon shows
/// with the check and a tooltip that names the reason.
enum PrivacyHold: Equatable {
    case passwordManager
    case privateWindow
    case passwordField
    /// A finance, account or government site, from the engine's list.
    case sensitiveSite
}

/// Web browsers whose page address is read to tell sensitive sites.
let webBrowsers: Set<String> = chromiumBrowsers.union([
    "com.apple.Safari", "com.apple.SafariTechnologyPreview", "org.mozilla.firefox",
    "company.thebrowser.Browser", "com.vivaldi.Vivaldi", "com.operasoftware.Opera",
])

/// The privacy reason completion is held back in the frontmost window, if any: a password manager,
/// a private Chromium window, or secure input, which a password field turns on. Other excluded
/// apps (a terminal, say) have none, even with secure input. `windowTitle` is only asked for
/// Chromium browsers and Safari. A focused password field without secure input is told apart by
/// the caller.
func privacyHold(bundleIdentifier: String?, secureInput: Bool = false,
                 windowTitle: () -> String?) -> PrivacyHold? {
    let app = bundleIdentifier ?? ""
    if passwordManagerApps.contains(app) { return .passwordManager }
    if excludedApps.contains(app) { return nil }
    if isPrivateWindow(app: app, windowTitle: windowTitle) { return .privateWindow }
    return secureInput ? .passwordField : nil
}

/// Safari. Its window's accessible title is the page title, and a private window adds a mark at
/// the end: `Start Page, Private Browsing` in English, `スタートページ、プライベートブラウズ` in
/// Japanese. The mark is in the language of Safari, so it is matched from a list.
let safariApps: Set<String> = ["com.apple.Safari", "com.apple.SafariTechnologyPreview"]

/// The ends of a private Safari window's accessible title, by language.
let privateSafariTitleEnds = [", Private Browsing", "\u{3001}プライベートブラウズ"]

/// Whether a Safari window's accessible title marks a private window.
func isPrivateSafariWindowTitle(_ title: String) -> Bool {
    let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
    return privateSafariTitleEnds.contains { title.hasSuffix($0) }
}

/// Whether the focused window of `app` is a private browser window, from its accessible title,
/// which is only asked for Chromium browsers and Safari.
func isPrivateWindow(app: String, windowTitle: () -> String?) -> Bool {
    if chromiumBrowsers.contains(app) {
        return windowTitle().map(isPrivateChromiumWindowTitle) ?? false
    }
    if safariApps.contains(app) {
        return windowTitle().map(isPrivateSafariWindowTitle) ?? false
    }
    return false
}

/// Chromium browsers. Their window's accessible title is the page title, the browser's name and,
/// with several profiles, the profile's name, and private windows add a mark in parentheses at the
/// end: `Example - Google Chrome (Incognito)`, `Example - Google Chrome（シークレット モード）` in
/// Japanese, and the same for guest and isolated windows. The window's plain title has no mark.
let chromiumBrowsers: Set<String> = [
    "com.google.Chrome", "com.google.Chrome.beta", "com.google.Chrome.dev",
    "com.google.Chrome.canary", "org.chromium.Chromium", "com.brave.Browser",
    "com.microsoft.edgemac",
]

/// Whether a Chromium window's accessible title marks a private window: it ends in a closing
/// parenthesis, which no word list or language is needed for. A normal window's title ends with
/// the browser's or the profile's name.
func isPrivateChromiumWindowTitle(_ title: String) -> Bool {
    guard let last = title.trimmingCharacters(in: .whitespacesAndNewlines).last else { return false }
    return last == ")" || last == "\u{FF09}"
}

/// Whether the frontmost app's focus may be read at all: not while a password field holds secure
/// input, not in an excluded app, and not in a private Chromium or Safari window. `windowTitle`
/// gives the accessible title of the app's focused window and is only asked for those browsers.
func focusReadable(
    secureInput: Bool, bundleIdentifier: String?, windowTitle: () -> String? = { nil }
) -> Bool {
    let app = bundleIdentifier ?? ""
    guard !secureInput, !excludedApps.contains(app) else { return false }
    return !isPrivateWindow(app: app, windowTitle: windowTitle)
}

/// Whether the focused element is a plain text input that is not a password field or part of the
/// window chrome (whether it can be written is checked apart). Page content sits under an
/// AXWebArea and is accepted as is. Outside a web area, multi-line text areas are accepted, and
/// single-line text fields (the compose field of Messages, for one) when they are at least
/// `minimumSingleLineWidth` wide and are not search fields: narrower ones are mostly names,
/// numbers and the like, which are no prose and whose text would be sent for nothing. Fields are
/// refused when a label names them as an address or location, which also keeps out browser
/// address bars, whose accessibility trees differ by browser.
///
/// `width` is the field's width in points, nil when unknown.
///
/// `ancestorRoles` are the roles of the element's parent, its parent's, and so on; only the first
/// 12 are read, and no more than needed.
func isCompletionTarget<Ancestors: Sequence>(
    role: String?, subrole: String?, ancestorRoles: Ancestors,
    description: String?, identifier: String?, width: CGFloat? = nil
) -> Bool where Ancestors.Element == String? {
    // Web search boxes (Google's, for one) are text inputs with role="combobox". They are
    // accepted only inside a web area, and only when their text can be written, so native combo
    // boxes and pop-up menus stay out.
    guard role == AXName.textArea || role == AXName.textField || role == AXName.comboBox,
          subrole != AXName.secureTextField else { return false }
    for nodeRole in ancestorRoles.prefix(12) {
        if nodeRole == AXName.webArea { return true }
        if nodeRole == AXName.toolbar { return false }
    }
    // Outside a web area: text areas, and wide single-line fields that are not search fields.
    // Combo boxes (pop-up menus) stay out.
    switch role {
    case AXName.textArea: break
    case AXName.textField:
        guard subrole != AXName.searchField, let width, width >= minimumSingleLineWidth else { return false }
    default: return false
    }
    let names: Set<String> = ["url", "address", "location"]
    for label in [description, identifier] {
        // Whole words only, so that "curl" or "hurl" do not match "url".
        let words = (label ?? "").lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
        if !names.isDisjoint(with: words) { return false }
    }
    return true
}

/// The text field with the focus when the app reports a button instead. WebKit leaves what is
/// inside a role="button" element out of the accessibility tree, so in a composer wrapped in one
/// (Muse's) the focus is reported on the wrapper, which has no text and no children. The field is
/// still reached from the caret: `candidates` are the element holding the web area's text caret
/// and its editable ancestor, and one of them is taken if it is a text input that says it has the
/// focus. `candidates` is read only for a button.
func hiddenField<Element>(focusedRole: String?, candidates: () -> [Element],
                          role: (Element) -> String?, isFocused: (Element) -> Bool) -> Element? {
    guard focusedRole == AXName.button else { return nil }
    return candidates().first {
        let name = role($0)
        return (name == AXName.textArea || name == AXName.textField) && isFocused($0)
    }
}

/// Whether a field takes text: AXSelectedText can be set (inserting at the caret), or AXValue can
/// (Messages' compose field refuses the first and takes the second). Inserting then types the
/// text when setting it changes nothing, so a field that only claims to be writable still works.
func fieldTakesText(selectedTextSettable: Bool, valueSettable: Bool) -> Bool {
    selectedTextSettable || valueSettable
}

/// The caret of a field read through AXValue and AXSelectedTextRange, as a place in the text, or
/// nil when the field is too long, a range is selected, or the caret is outside the text.
func collapsedCaret(textLength: Int, location: Int, length: Int) -> Int? {
    guard textLength <= 20_000, length == 0, location >= 0, location <= textLength else { return nil }
    return location
}

// MARK: - Key events

/// Keeps a tagged demo Tab separate from physical Tab when pairing down and up events.
struct KeyboardTapKey: Equatable {
    static let tabCode: Int64 = 0x30
    private static let demoTabMarker: Int64 = 0x5453_5442 // "TSTB", as on Windows.
    private static let demoTextMarker: Int64 = 0x5453_5454 // "TSTT".

    let code: Int64
    let isDemoTab: Bool
    let isDemoText: Bool

    init?(code: Int64, marker: Int64, demoInputEnabled: Bool) {
        isDemoTab = marker == Self.demoTabMarker
        isDemoText = marker == Self.demoTextMarker
        guard !isDemoTab || (demoInputEnabled && code == Self.tabCode),
              !isDemoText || (demoInputEnabled && code == 0) else { return nil }
        self.code = code
    }
}

// MARK: - Input methods and composition

/// What a field reports about text being composed by an input method.
enum MarkedText: Equatable {
    case none
    case composing
    /// The field does not report it: Chromium, Pages and Keynote neither list nor answer the
    /// attribute, even while composing, and Mail's message body lists it but never answers.
    case unknown
}

/// What reading AXTextInputMarkedRange gave.
enum MarkedRangeReading: Equatable {
    /// A range of this many UTF-16 units.
    case range(length: Int)
    /// A value that is not a range.
    case notARange
    /// No value; `listed` says whether the element names the attribute at all.
    case noValue(listed: Bool)
    /// Any other error.
    case failed
}

/// NSTextView answers with a range (empty when nothing is composed); Safari lists the attribute
/// but has no value for it while nothing is composed. A web area edited as a whole (Mail's message
/// body) lists the attribute but never answers it, nor its text-marker form, even while
/// composing, so it is not even read there.
func judgeMarkedText(role: String?, read: () -> MarkedRangeReading) -> MarkedText {
    if role == AXName.webArea { return .unknown }
    switch read() {
    case .range(let length): return length == 0 ? .none : .composing
    case .notARange, .failed: return .unknown
    case .noValue(let listed): return listed ? .none : .unknown
    }
}

/// Whether an input source can compose text: an input method, except in the Roman mode of a
/// Japanese one, which types characters as they are. Other input methods compose even when they
/// count as ASCII-capable (Vietnamese Telex, for one).
func inputSourceComposes(isKeyboardLayout: Bool, sourceID: String?) -> Bool {
    if isKeyboardLayout { return false }
    guard let sourceID else { return true }
    return !sourceID.hasSuffix(".Roman")
}

/// A key down as the composition tracker needs it.
struct KeyPress {
    var keyCode: Int64
    /// Posted by Tsuzuki to type an accepted suggestion; it bypasses the input method.
    var typedByTsuzuki = false
    var commandOrControl = false
    /// The first UTF-16 unit the key types, if it types any.
    var firstUnit: UInt16?
}

/// Text that an input method may still be composing in a field that does not report it (see
/// `MarkedText.unknown`), judged from the keys typed. Composition starts with a key that types a
/// character while an input method is active. It ends with Return, which commits in the input
/// methods we know of; when the field's text, having changed, is back to what it was before the
/// composition (it was cancelled, by Esc or Backspace, for one); or with a click, another field
/// or a keyboard layout. Anything else leaves it open, so a suggestion never appears while text
/// may be uncommitted. Unchanged text alone ends nothing: the key may not have reached the app
/// yet, and Chromium reports new text with a delay.
struct CompositionTracker<Element> {
    /// The field, its text before the first key of the composition, and whether that text has
    /// been seen to change since.
    private(set) var state: (element: Element, base: String?, changed: Bool)?
    private let same: (Element, Element) -> Bool

    init(same: @escaping (Element, Element) -> Bool) {
        self.same = same
    }

    /// A click commits whatever is being composed.
    mutating func reset() {
        state = nil
    }

    /// Called for every key down, before the app and its input method see it. `focused` reads the
    /// focused element, what it reports about marked text, and its text; it is read only when the
    /// key may start a composition.
    mutating func keyDown(_ key: KeyPress, inputMethodActive: () -> Bool,
                          focused: () -> (element: Element, marked: MarkedText, text: () -> String?)?) {
        guard !key.typedByTsuzuki else { return }
        // Return and keypad Enter commit.
        if key.keyCode == 36 || key.keyCode == 76 {
            state = nil
            return
        }
        guard state == nil, inputMethodActive(), !key.commandOrControl,
              let unit = key.firstUnit, let scalar = Unicode.Scalar(unit),
              // A space with nothing composed types a space; it starts no composition.
              !CharacterSet.controlCharacters.contains(scalar), scalar != " ",
              let field = focused(), field.marked == .unknown else { return }
        state = (field.element, field.text(), false)
    }

    /// Whether text may be uncommitted in `element`, whose current text `text` reads.
    mutating func composing(in element: Element, text: () -> String?) -> Bool {
        guard let current = state else { return false }
        guard same(current.element, element) else {
            state = nil
            return false
        }
        let value = text()
        // An emptied field holds nothing uncommitted either.
        if value != current.base, value?.isEmpty != true {
            state?.changed = true
        } else if current.changed || value != current.base {
            state = nil
            return false
        }
        return true
    }

    /// Whether completion has to wait in the focused `element` because text may be being
    /// composed. With an input method (Japanese, for one) completion runs only while nothing is
    /// composed; fields that do not say so are judged from the keys typed into them. Without one,
    /// nothing is composed and the tracker is cleared.
    mutating func blocksCompletion(inputMethodActive: Bool, element: Element, marked: () -> MarkedText,
                                   text: () -> String?) -> Bool {
        guard inputMethodActive else {
            state = nil
            return false
        }
        switch marked() {
        case .none: return false
        case .composing: return true
        case .unknown: return composing(in: element, text: text)
        }
    }
}

// MARK: - Text and caret

/// Integer geometry passed to the shared engine. AX rectangles can be missing or unusable.
struct CaretSnapshotRect: Equatable {
    let x: Int32
    let y: Int32
    let width: Int32
    let height: Int32
}

func checkedCaretSnapshotRect(_ rect: CGRect) -> CaretSnapshotRect? {
    guard !rect.isNull, !rect.isInfinite, rect.size.width >= 0, rect.size.height > 0,
          let x = Int32(exactly: rect.origin.x.rounded()),
          let y = Int32(exactly: rect.origin.y.rounded()),
          let width = Int32(exactly: rect.size.width.rounded()),
          let height = Int32(exactly: rect.size.height.rounded()), height > 0,
          !x.addingReportingOverflow(width).overflow,
          !y.addingReportingOverflow(height).overflow else { return nil }
    return CaretSnapshotRect(x: x, y: y, width: width, height: height)
}

/// Bound the full frame handed to ScreenCaptureKit, not just the eventual page crop.
/// Eight million pixels are enough for a 4K frame and cap the raw image allocation.
func checkedCaptureDimensions(width: CGFloat, height: CGFloat,
                              minimumHeight: Int = 1) -> (width: Int, height: Int)? {
    let maxSide: CGFloat = 4096
    let maxPixels = 8 * 1024 * 1024
    guard width.isFinite, height.isFinite, width > 0, height > 0,
          width <= maxSide, height <= maxSide else { return nil }
    let pixelWidth = max(1, Int(width.rounded()))
    let pixelHeight = max(minimumHeight, Int(height.rounded()))
    guard pixelHeight <= Int(maxSide), pixelHeight > 0,
          pixelWidth <= maxPixels / pixelHeight else { return nil }
    return (pixelWidth, pixelHeight)
}

/// What the shell read from a field: its whole text, where the caret is in it (in UTF-16 units),
/// and the caret's rectangle in top-left screen coordinates.
struct FieldReading: Equatable {
    let text: String
    let offset: Int
    let caret: CGRect
}

/// The text before and after the caret as the engine takes it: everything before, and as much
/// after as it reads (2000 units) plus one to see that the rest was cut.
func splitAtCaret(_ text: String, offset: Int) -> (before: String, after: String) {
    (String(decoding: text.utf16.prefix(offset), as: UTF16.self),
     String(decoding: text.utf16.dropFirst(offset).prefix(2001), as: UTF16.self))
}

/// AX metadata crosses a process boundary and need not contain a usable line or range.
enum CaretMetadataError: Error {
    case invalid
}

func caretLineScan(start: Int) throws -> Range<Int> {
    let (end, overflow) = start.addingReportingOverflow(1000)
    guard start >= 0, !overflow else { throw CaretMetadataError.invalid }
    return start..<end
}

func caretLineEnd(location: Int, length: Int) throws -> Int {
    let (end, overflow) = location.addingReportingOverflow(length)
    guard location >= 0, length >= 0, !overflow else { throw CaretMetadataError.invalid }
    return end
}

/// Where an AX selection offset falls in the field's AXValue. Safari puts one extra line break
/// into AXValue after each paragraph with a margin (Gemini's <p> lines), while selections,
/// bounds and line ranges leave it out. Such a break doubles a run of line breaks, so when the
/// value is longer than the line ranges by exactly the number of runs of two or more breaks,
/// each run is taken to hold one extra break. Otherwise the offsets agree as they are.
///
/// `lineRangesEnd` reads the end of the field's last line in selection offsets, or nil when the
/// field has no insertion point line; it is read only when the text has such runs.
func valueOffset(text: String, selection: Int, lineRangesEnd: () throws -> Int?) rethrows -> Int {
    let units = Array(text.utf16)
    var runs = 0
    var index = 0
    while index < units.count {
        var length = 0
        while index + length < units.count, units[index + length] == 0x0A { length += 1 }
        if length >= 2 { runs += 1 }
        index += max(length, 1)
    }
    guard runs > 0, let total = try lineRangesEnd(), total > 0, units.count - total == runs else {
        return selection
    }
    var offset = 0
    index = 0
    while index < units.count {
        var length = 0
        while index + length < units.count, units[index + length] == 0x0A { length += 1 }
        if length >= 2 {
            // The run takes length - 1 selection offsets: before it, then after each kept break.
            if selection >= offset, selection <= offset + length - 1 {
                let step = selection - offset
                return step == 0 ? index : index + step + 1
            }
            offset += length - 1
            index += length
            continue
        }
        if offset == selection { return index }
        index += 1
        offset += 1
    }
    return offset == selection ? units.count : selection
}

/// The UTF-16 unit before `offset` in `text`, or nil at the start.
func unit(before offset: Int, in text: String) -> UInt16? {
    guard offset > 0 else { return nil }
    let utf16 = text.utf16
    return utf16[utf16.index(utf16.startIndex, offsetBy: offset - 1)]
}

func isLineBreak(_ unit: UInt16?) -> Bool {
    unit.flatMap(Unicode.Scalar.init).map(CharacterSet.newlines.contains) ?? false
}

/// Chromium can leave the numeric selection just before the final break,
/// or put a zero-width placeholder and a second break after it (Discord).
/// Only use this interpretation when a text marker independently confirms the empty line.
func trailingEmptyLine(text: String, offset: Int) -> (offset: Int, placeholder: Bool)? {
    let units = text.utf16
    guard offset >= 0, offset <= units.count else { return nil }
    let suffix = units.dropFirst(offset)
    if suffix.count == 1, isLineBreak(suffix.first) {
        return (units.count, false)
    }
    guard isLineBreak(units.prefix(offset).last) else { return nil }
    if suffix.isEmpty { return (offset, false) }
    if suffix.count == 2, suffix.first == 0xFEFF, isLineBreak(suffix.last) {
        return (offset, true)
    }
    return nil
}

/// The rect of the character before the caret. Chromium (and so Electron apps such as Claude's
/// desktop app) answers an empty rect for a range on a contenteditable itself, while the
/// static-text leaf holding the character knows it; the leaf is asked only when the direct
/// answer is empty.
func characterRect(direct: CGRect?, leaf: () -> CGRect?) -> CGRect? {
    if let direct, direct.width > 0, direct.height > 0 { return direct }
    return leaf() ?? direct
}

/// The bounds a field reports around its caret, read only when needed.
struct CaretBounds {
    /// The character before the caret.
    var previousCharacter: () -> CGRect?
    /// The zero-length range at the caret.
    var collapsed: () -> CGRect?
    /// The field's first character.
    var firstCharacter: () -> CGRect?
    /// The top edge of the field's frame.
    var fieldTop: () -> CGFloat?
}

/// The caret of a field read through AXValue, from the unit before it and the bounds the field
/// reports. A zero-length range at the caret can report a rect on the wrong line, so the preceding
/// character is measured and its trailing edge taken. After a line break (or in an empty field)
/// there is no such character, so the zero-length rect is used.
func valueFieldCaret(previous: UInt16?, bounds: CaretBounds) -> CGRect? {
    let lineBreak = isLineBreak(previous)
    var caret = CGRect.zero
    if previous != nil, !lineBreak, let rect = bounds.previousCharacter(), rect.width > 0 {
        caret = CGRect(x: rect.maxX, y: rect.minY, width: 0, height: rect.height)
    }
    if caret.height <= 0, let zero = bounds.collapsed(), zero.height > 0 {
        // NSTextView (TextEdit, Notes) reports a zero-length range at the end of the text one
        // line above the caret, so only its x and height are trusted. After a line break, the
        // caret sits at least one line below the top of the break's own rect (which covers
        // only the break's line in TextEdit); in an empty field, the caret cannot sit above
        // the field's own frame.
        caret = zero
        if lineBreak {
            if let rect = bounds.previousCharacter(), rect.height > 0 {
                caret.origin.y = max(zero.minY, rect.minY + zero.height)
            }
            // Safari can place a zero-length range on an empty line at the right edge of the
            // field; an empty line starts where the text does.
            if let rect = bounds.firstCharacter(), rect.width > 0, rect.height > 0 {
                caret.origin.x = min(caret.minX, rect.minX)
            }
        } else if previous == nil, let top = bounds.fieldTop(), zero.minY < top {
            caret.origin.y += zero.height
        }
    }
    guard caret.height > 0, !caret.isInfinite, !caret.isNull else { return nil }
    return caret
}

/// A left-aligned native paragraph can report the soft break's bounds and the
/// following empty line, while omitting caret bounds on that line.
func nativeSoftLineCaret(first: CGRect, separator: CGRect, field: CGRect) -> CGRect? {
    guard first.width > 0, first.height > 0, separator.width == 0, separator.height > 0,
          field.contains(first), field.contains(separator.origin), separator.minY >= first.minY,
          first.minX - field.minX <= separator.height else { return nil }
    let caret = CGRect(x: first.minX, y: separator.maxY, width: 0, height: separator.height)
    guard field.contains(caret.origin), caret.maxY <= field.maxY else { return nil }
    return caret
}

/// A selected text marker can locate the caret even when the editor's numeric ranges cannot.
func textMarkerCaret(collapsed: CGRect?, previousCharacter: () -> CGRect?) -> CGRect? {
    if let collapsed, collapsed.height > 0, collapsed.height.isFinite,
       collapsed.minX.isFinite, collapsed.minY.isFinite {
        return CGRect(x: collapsed.minX, y: collapsed.minY, width: 0, height: collapsed.height)
    }
    guard let previous = previousCharacter(), previous.width > 0, previous.height > 0,
          previous.height.isFinite, previous.maxX.isFinite, previous.minY.isFinite else { return nil }
    return CGRect(x: previous.maxX, y: previous.minY, width: 0, height: previous.height)
}

/// WebKit's text markers, as a web area edited as a whole answers them: Mail's message body
/// answers neither AXValue nor AXSelectedTextRange, only these.
protocol TextMarkerReader {
    associatedtype Marker
    /// AXStartTextMarker and AXEndTextMarker.
    var startMarker: Marker? { get }
    var endMarker: Marker? { get }
    /// AXSelectedTextMarkerRange's two ends.
    var selectedMarkers: (start: Marker, end: Marker)? { get }
    /// The text between two markers, in either order.
    func string(from: Marker, to: Marker) -> String?
    /// The bounds of the text between two markers, in either order.
    func bounds(from: Marker, to: Marker) -> CGRect?
    /// AXPreviousTextMarkerForTextMarker.
    func marker(before: Marker) -> Marker?
    /// Whether the element that holds the text at the marker has an editable ancestor.
    func isEditable(at: Marker) -> Bool
}

extension TextMarkerReader {
    /// The web area's whole text, between its first and last markers.
    var wholeText: String? {
        guard let start = startMarker, let end = endMarker else { return nil }
        return string(from: start, to: end)
    }
}

/// A web area that has the focus itself is being edited as a whole: Mail's message body, for one.
/// It counts as editable when the text at the caret names an editable ancestor, which read-only
/// pages (and Mail's message viewer) do not. A selection that is not empty is no caret.
func readWebArea<Reader: TextMarkerReader>(_ reader: Reader) -> FieldReading? {
    guard let start = reader.startMarker, let end = reader.endMarker,
          let selection = reader.selectedMarkers,
          reader.string(from: selection.start, to: selection.end)?.isEmpty == true,
          reader.isEditable(at: selection.start),
          let before = reader.string(from: start, to: selection.start),
          let after = reader.string(from: selection.start, to: end) else { return nil }
    let caret = selection.start
    let text = before + after
    guard text.utf16.count <= 20_000 else { return nil }
    // As in other fields, the trailing edge of the preceding character, unless it is a line break
    // or there is none; then the collapsed selection, which WebKit draws as the caret.
    var rect = CGRect.zero
    if let last = before.last, !last.isNewline, let previous = reader.marker(before: caret),
       let measured = reader.bounds(from: previous, to: caret), measured.width > 0 {
        rect = CGRect(x: measured.maxX, y: measured.minY, width: 0, height: measured.height)
    }
    if rect.height <= 0, let collapsed = reader.bounds(from: caret, to: caret), collapsed.height > 0 {
        rect = CGRect(x: collapsed.minX, y: collapsed.minY, width: 0, height: collapsed.height)
    }
    guard rect.height > 0, !rect.isInfinite, !rect.isNull else { return nil }
    return FieldReading(text: text, offset: before.utf16.count, caret: rect)
}

/// Whether a focused web area is being edited as a whole (its caret sits in editable text), for
/// the menu bar status. Unlike `readWebArea`, a selection still counts: completion only waits.
func webAreaEditable<Reader: TextMarkerReader>(_ reader: Reader) -> Bool {
    guard let selection = reader.selectedMarkers else { return false }
    return reader.isEditable(at: selection.start)
}

// MARK: - Inserting

/// The focused field as inserting needs it.
protocol InsertionTarget {
    /// A web area edited as a whole (Mail's message body).
    var isWebArea: Bool { get }
    /// AXValue, read again on every call.
    func value() -> String?
    /// Sets AXSelectedText; whether the call reported success.
    func setSelectedText(_ text: String) -> Bool
    /// Types the text as key events; whether they could be posted.
    func type(_ text: String) -> Bool
}

/// Inserts `text` at the caret; whether it went in. A web area being edited as a whole reports
/// success for AXSelectedText and keeps an empty AXValue whatever happens, so it is typed into.
/// Some web editors (the X composer in Safari, for one) report success but keep their text,
/// because they only take changes that arrive as input events; the text is typed there too.
func insertText<Target: InsertionTarget>(_ text: String, into target: Target) -> Bool {
    if target.isWebArea { return target.type(text) }
    let before = target.value()
    if target.setSelectedText(text), before == nil || target.value() != before { return true }
    return target.type(text)
}

// MARK: - Window images

/// A browser page must fit inside the window and start below its top edge, where browser chrome
/// can overlay the page. Without reliable page geometry, send text only.
func windowImageArea(window: CGRect, page: CGRect?, requiresPage: Bool) -> CGRect? {
    func usable(_ rect: CGRect) -> Bool {
        !rect.isInfinite && rect.origin.x.isFinite && rect.origin.y.isFinite
            && rect.size.width.isFinite && rect.size.width >= 1
            && rect.size.height.isFinite && rect.size.height >= 1
    }
    guard usable(window) else { return nil }
    guard requiresPage else { return window }
    guard let page, usable(page),
          page.minY > window.minY, window.contains(page) else { return nil }
    return page
}

// MARK: - Accessibility of other apps

/// Whether an app ships Chromium directly or through WebView2.
func isChromiumFrameworks(_ names: [String]) -> Bool {
    names.contains { $0.hasSuffix(" Framework.framework") || $0 == "MSWebView2.framework" }
}

/// Whether to ask an app to expose its full accessibility tree. Keynote and Pages report their
/// canvas, a scroll area holding nothing but scroll bars, as the focused element until asked, and
/// Chromium reports no focused element inside a web page. `focus` is the focused element's role
/// and its children's roles, or nil when there is no focused element.
func shouldWakeAccessibility(focus: (role: String?, childRoles: [String?]?)?, isChromium: () -> Bool) -> Bool {
    guard let focus else { return isChromium() }
    guard focus.role == AXName.scrollArea, let children = focus.childRoles else { return false }
    return children.allSatisfy { $0 == AXName.scrollBar }
}

/// How long to wait before asking an app again that still reports no focused element.
let wakeRetryInterval: TimeInterval = 3

/// Whether an app may be asked (again) to expose its accessibility tree. A Chromium app that is
/// still starting can miss the request and then never report a focused element, so while there is
/// none it is asked again after a while. One that reports a focus is asked only the first time.
func mayAskToWake(lastAsked: TimeInterval?, now: TimeInterval, hasFocus: Bool) -> Bool {
    guard let lastAsked else { return true }
    return !hasFocus && now - lastAsked >= wakeRetryInterval
}

// MARK: - Consent and starting

/// macOS 27.0–27.2 renamed Accessibility in Privacy & Security. macOS 27.3 split the
/// combined permission and restored the Accessibility label.
func accessibilitySettingsPaneKey(
    for version: OperatingSystemVersion = ProcessInfo.processInfo.operatingSystemVersion
) -> String {
    version.majorVersion == 27 && version.minorVersion < 3
        ? "deviceControlSettingsPane" : "accessibilitySettingsPane"
}

/// Whether the user agreed to send text to the AI service. The Windows installer asks this; there
/// is no installer on a Mac, so the first-run guide does, and nothing is sent before.
enum Consent {
    static let key = "shareConsent"

    static func given(in defaults: UserDefaults = .standard) -> Bool {
        defaults.bool(forKey: key)
    }

    static func record(_ value: Bool, in defaults: UserDefaults = .standard) {
        defaults.set(value, forKey: key)
    }

    /// The value of the guide's `set_consent` action, from its arguments (`{"value": true}`), or
    /// nil when they hold no boolean value.
    static func value(fromArguments json: String) -> Bool? {
        guard let data = json.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let value = object["value"] as? NSNumber,
              CFGetTypeID(value) == CFBooleanGetTypeID() else { return nil }
        return value.boolValue
    }
}

/// Whether the app asks for the Screen Recording permission at launch. The first-run guide asks a
/// new user, so this is for someone who finished the guide before window images existed, and only
/// once: the system shows its prompt once, and a later denial is changed in System Settings.
func shouldRequestScreenCapture(welcomed: Bool, granted: Bool, asked: Bool) -> Bool {
    welcomed && !granted && !asked
}

/// Whether the app has asked for Screen Recording, kept in the user defaults.
enum ScreenCaptureAsked {
    static let key = "askedScreenRecording"

    static func value(in defaults: UserDefaults = .standard) -> Bool { defaults.bool(forKey: key) }

    static func record(in defaults: UserDefaults = .standard) { defaults.set(true, forKey: key) }
}

/// The verified connection needed to return to step three after a Screen Recording restart.
/// The key stays in Keychain and the memory already has its own file.
enum ScreenRecordingResume {
    private static let key = "guideScreenRecordingConnection"

    static func connection(in defaults: UserDefaults = .standard) -> [String: String]? {
        defaults.dictionary(forKey: key) as? [String: String]
    }

    static func record(fromArguments json: String, in defaults: UserDefaults = .standard) -> Bool {
        guard let arguments = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any],
              let connection = arguments["connection"] as? [String: Any],
              let provider = connection["provider"] as? String,
              let model = connection["model"] as? String else { return false }
        defaults.set(["provider": provider, "model": model, "base_url": connection["base_url"] as? String ?? ""],
                     forKey: key)
        return true
    }

    static func clear(in defaults: UserDefaults = .standard) {
        defaults.removeObject(forKey: key)
    }
}

/// What the app does once it has launched: a new user (or one who never agreed) sees the guide,
/// whose closing starts completion; anyone else starts at once.
enum LaunchStep: Equatable {
    case showGuide
    case startCompletion
    case nothing
}

func launchStep(engineRunning: Bool, welcomed: Bool, resumeGuide: Bool = false) -> LaunchStep {
    guard engineRunning else { return .nothing }
    return welcomed && !resumeGuide ? .startCompletion : .showGuide
}

/// What starting completion does before the keyboard is watched.
enum StartCheck: Equatable {
    /// No consent: show the guide when the user asked to start, else stay quiet.
    case needsConsent(showGuide: Bool)
    /// No Accessibility grant: show the permission card.
    case needsAccessibility
    case proceed
}

/// Consent comes first: the Accessibility check can show the system's prompt, which is not shown
/// to a user who has not agreed. `trusted` is asked only once consent is given.
func startCheck(interactive: Bool, consentGiven: Bool, trusted: () -> Bool) -> StartCheck {
    guard consentGiven else { return .needsConsent(showGuide: interactive) }
    guard trusted() else { return .needsAccessibility }
    return .proceed
}

// MARK: - Menu bar

/// Whether the focus is in a field that can be completed, and in which app; the status is told
/// only when that changes.
struct FieldStatusTracker {
    private(set) var last: (pid: Int32, hasField: Bool, hold: PrivacyHold?)?

    /// Records the newest state; whether it differs from the last one.
    mutating func update(pid: Int32, hasField: Bool, hold: PrivacyHold? = nil) -> Bool {
        if let last, last.pid == pid, last.hasField == hasField, last.hold == hold { return false }
        last = (pid, hasField, hold)
        return true
    }
}

/// The title of the item that pauses or resumes completion, as on Windows. Before completion has
/// started (a permission is missing) the item says Resume, because choosing it starts completion.
func startItemTitle(running: Bool, paused: Bool, pause: String, resume: String) -> String {
    guard running else { return resume }
    return paused ? resume : pause
}

// MARK: - Suggestion style

/// The font a field reports for the text at the caret; any part may be missing.
struct FieldFont: Equatable {
    var name: String?
    var family: String?
    var size: CGFloat?

    var isBold: Bool { name?.lowercased().contains("bold") == true }

    /// Chromium may report only the CSS size. The system UI font scales down Japanese
    /// glyphs, so use web sans-serif metrics in that case. Keep private system faces.
    var useWebFallback: Bool {
        guard let size, size.isFinite, size > 0, size < 1000 else { return false }
        return name == nil && family == nil
    }
}

/// Compare a short run of proportional text with the same run in the fallback face.
/// AX ranges and the caret offset count UTF-16 units.
func latinSample(in text: String, offset: Int) -> String? {
    guard offset >= 12, offset <= text.utf16.count else { return nil }
    let units = text.utf16.prefix(offset).suffix(48).reversed().prefix { (32...126).contains($0) }
    guard units.count >= 12 else { return nil }
    return String(decoding: units.reversed(), as: UTF16.self)
}

func suggestionWidthScale(start: CGRect, caret: CGRect, naturalWidth: CGFloat) -> CGFloat {
    guard naturalWidth > 0, abs(start.midY - caret.midY) <= 1,
          abs(start.height - caret.height) <= 1 else { return 1 }
    let ratio = (caret.minX - start.minX) / naturalWidth
    // Ignore rounding and ranges that likely span different styles or lines.
    return (0.8...1.2).contains(ratio) && abs(ratio - 1) > 0.015 ? ratio : 1
}

/// A few adjacent full-width letters give a more precise em than a rounded caret.
/// Exclude punctuation, which can have contextual spacing.
func fullWidthSample(in text: String, offset: Int) -> Range<Int>? {
    let units = text.utf16.prefix(offset).suffix(9)
    var end = offset
    var count = 0
    sample: for unit in units.reversed() {
        switch unit {
        case 0x3041...0x3096, 0x30A1...0x30FA, 0x4E00...0x9FFF, 0xAC00...0xD7A3:
            count += 1
            if count == 8 { break sample }
        case 0x3001, 0x3002:
            guard end == offset && count == 0 else { break sample }
            end -= 1
        default:
            break sample
        }
    }
    return count >= 3 ? (end - count)..<end : nil
}

/// Reject wrapped, stale, or implausibly scaled ranges.
func measuredEm(rect: CGRect, count: Int, caret: CGRect) -> CGFloat? {
    guard count > 0, caret.height > 0, abs(rect.midY - caret.midY) <= 1,
          abs(rect.height - caret.height) <= 1, rect.maxX <= caret.maxX + 1 else { return nil }
    let size = rect.width / CGFloat(count)
    return (0.85...1.1).contains(size / caret.height) ? size : nil
}

/// The size of the suggestion's font in screen points. The reported size is the document's, which
/// leaves out the editor's zoom, so it is used only while a line of it (`naturalLineRatio` times
/// the size) is about as tall as the caret; otherwise the size is fitted to the caret, as on
/// Windows when a field reports no usable size.
func suggestionFontSize(reported: CGFloat?, naturalLineRatio: CGFloat, caretHeight: CGFloat) -> CGFloat {
    let ratio = naturalLineRatio.isFinite && naturalLineRatio > 0 ? naturalLineRatio : 1.2
    let fitted = max(1, caretHeight / ratio)
    guard let reported, reported.isFinite, reported > 0, reported < 1000 else { return fitted }
    let shown = caretHeight / (reported * ratio)
    return (0.8...1.35).contains(shown) ? reported : fitted
}

/// When the first glyph is centered inside a CSS line box, its distance from the top
/// gives half the line pitch. Ignore larger gaps such as document margins.
func suggestionLineStep(start: CGRect, top: CGFloat, lineHeight: CGFloat, horizontalInset: CGFloat = 0) -> CGFloat {
    // A bordered textarea has padding on both axes, separate from the line box.
    if horizontalInset >= 2 && abs(start.minY - top - horizontalInset) <= 1 { return lineHeight }
    let pitch = 2 * ceil(start.midY - top)
    return pitch > lineHeight && pitch <= 1.4 * lineHeight ? pitch : lineHeight
}

/// Allow one continuation line when the start of this line and the available space are known.
func suggestionLines(caret: CGRect, start: CGRect, left: CGFloat, bottom: CGFloat, lineHeight: CGFloat) -> Int {
    guard start.width > 0, start.height > 0, start.minX >= left, start.minX < caret.minX,
          abs(start.midY - caret.midY) < caret.height / 2,
          caret.midY + 1.5 * max(lineHeight, caret.height) <= bottom else { return 1 }
    return 2
}

/// Whether the pointer has moved far enough from where typing last happened to count as leaving
/// the text. Small motion is jitter. Distance is measured from the typing position, so repeated
/// small movements add up once the pointer is really away. Windows uses the same 16 px.
func pointerMovedFar(from origin: (x: Double, y: Double), to position: (x: Double, y: Double)) -> Bool {
    let distance = 16.0
    let dx = min(abs(origin.x - position.x), distance)
    let dy = min(abs(origin.y - position.y), distance)
    return dx * dx + dy * dy >= distance * distance
}

/// Whether the user has left the place they were typing in with the mouse. While away, nothing
/// starts a new suggestion until the next key press.
struct PointerWatch {
    /// Where the pointer was at the last key press.
    private var origin: (x: Double, y: Double)?
    private(set) var isAway = false

    mutating func typed(at position: (x: Double, y: Double)) {
        origin = position
        isAway = false
    }

    /// Returns true when this motion is the one that leaves the typing position.
    mutating func moved(to position: (x: Double, y: Double)) -> Bool {
        guard !isAway, let origin, pointerMovedFar(from: origin, to: position) else { return false }
        isAway = true
        return true
    }

    /// A click or the wheel.
    mutating func left() {
        isAway = true
    }
}
