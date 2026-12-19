import CoreGraphics
import ApplicationServices
import XCTest
@testable import ShellLogic

final class FieldTargetTests: XCTestCase {
    private func target(_ role: String?, subrole: String? = nil, ancestors: [String?] = [],
                        description: String? = nil, identifier: String? = nil, width: CGFloat? = nil) -> Bool {
        isCompletionTarget(role: role, subrole: subrole, ancestorRoles: ancestors,
                           description: description, identifier: identifier, width: width)
    }

    func testBrowserWindowImageRequiresPageBoundsBelowChrome() {
        let window = CGRect(x: 10, y: 20, width: 800, height: 600)
        let page = CGRect(x: 10, y: 80, width: 800, height: 540)
        XCTAssertEqual(windowImageArea(window: window, page: page, requiresPage: true), page)
        XCTAssertNil(windowImageArea(window: window, page: nil, requiresPage: true))
        XCTAssertNil(windowImageArea(window: window, page: .zero, requiresPage: true))
        XCTAssertNil(windowImageArea(window: window, page: .null, requiresPage: true))
        XCTAssertNil(windowImageArea(window: window, page: .infinite, requiresPage: true))
        let inverted = CGRect(x: 10, y: 120, width: 800, height: -40)
        XCTAssertNil(windowImageArea(window: window, page: inverted, requiresPage: true))
        XCTAssertNil(windowImageArea(window: window, page: window, requiresPage: true))
        XCTAssertNil(windowImageArea(window: window, page: page.offsetBy(dx: 1, dy: 0), requiresPage: true))
        XCTAssertNil(windowImageArea(window: window, page: page.offsetBy(dx: 0, dy: 1), requiresPage: true))
    }

    func testNativeWindowImageCanUseTheWholeWindow() {
        let window = CGRect(x: 10, y: 20, width: 800, height: 600)
        XCTAssertEqual(windowImageArea(window: window, page: nil, requiresPage: false), window)
    }

    func testNamesMatchTheSystemConstants() {
        XCTAssertEqual(AXName.textArea, kAXTextAreaRole)
        XCTAssertEqual(AXName.textField, kAXTextFieldRole)
        XCTAssertEqual(AXName.comboBox, kAXComboBoxRole)
        XCTAssertEqual(AXName.button, kAXButtonRole)
        XCTAssertEqual(AXName.secureTextField, kAXSecureTextFieldSubrole)
        XCTAssertEqual(AXName.searchField, kAXSearchFieldSubrole)
        XCTAssertEqual(AXName.toolbar, kAXToolbarRole)
        XCTAssertEqual(AXName.scrollArea, kAXScrollAreaRole)
        XCTAssertEqual(AXName.scrollBar, kAXScrollBarRole)
    }

    func testNativeTextAreaIsATarget() {
        // TextEdit, Notes: a text area in a scroll area in a window.
        XCTAssertTrue(target("AXTextArea", ancestors: ["AXScrollArea", "AXWindow", "AXApplication"]))
    }

    func testNarrowSingleLineFieldsOutsideAWebPageAreNot() {
        XCTAssertFalse(target("AXTextField", ancestors: ["AXGroup", "AXWindow"]))
        XCTAssertFalse(target("AXTextField", ancestors: ["AXGroup", "AXWindow"], width: 199))
        XCTAssertFalse(target("AXComboBox", ancestors: ["AXWindow"], width: 600))
    }

    func testWideSingleLineFieldsOutsideAWebPageAre() {
        // The compose field of Messages: 560 points wide, under a window and groups.
        XCTAssertTrue(target("AXTextField", ancestors: ["AXGroup", "AXGroup", "AXWindow"],
                             description: "Message", width: 560))
        XCTAssertTrue(target("AXTextField", ancestors: ["AXWindow"], width: 200))
    }

    func testSearchFieldsAreNot() {
        XCTAssertFalse(target("AXTextField", subrole: "AXSearchField", ancestors: ["AXWindow"], width: 600))
    }

    func testWideAddressFieldsAreStillRefused() {
        XCTAssertFalse(target("AXTextField", ancestors: ["AXWindow"], description: "Address", width: 600))
        XCTAssertFalse(target("AXTextField", ancestors: ["AXToolbar", "AXWindow"], width: 600))
    }

    func testFieldsInAWebPageAreTargets() {
        XCTAssertTrue(target("AXTextField", ancestors: ["AXGroup", "AXWebArea", "AXScrollArea"]))
        XCTAssertTrue(target("AXTextArea", ancestors: ["AXWebArea"]))
        // Google's search box: role="combobox".
        XCTAssertTrue(target("AXComboBox", ancestors: ["AXGroup", "AXGroup", "AXWebArea"]))
    }

    func testPasswordFieldsAreNever() {
        XCTAssertFalse(target("AXTextField", subrole: "AXSecureTextField", ancestors: ["AXWebArea"]))
        XCTAssertFalse(target("AXTextArea", subrole: "AXSecureTextField"))
    }

    func testFieldsInAToolbarAreNot() {
        // Safari's address bar sits in the toolbar, not in the page.
        XCTAssertFalse(target("AXTextField", ancestors: ["AXGroup", "AXToolbar", "AXWindow"]))
        XCTAssertFalse(target("AXTextArea", ancestors: ["AXToolbar"]))
    }

    func testOtherRolesAreNot() {
        for role in ["AXWebArea", "AXStaticText", "AXButton", "AXScrollArea", nil] {
            XCTAssertFalse(target(role, ancestors: ["AXWebArea"]), "\(role ?? "nil")")
        }
    }

    func testAddressFieldsAreRefusedByWholeWords() {
        XCTAssertFalse(target("AXTextArea", description: "URL"))
        XCTAssertFalse(target("AXTextArea", description: "Address and search bar"))
        XCTAssertFalse(target("AXTextArea", identifier: "location-field"))
        XCTAssertTrue(target("AXTextArea", description: "curl options"))
        XCTAssertTrue(target("AXTextArea", identifier: "hurl"))
        XCTAssertTrue(target("AXTextArea", description: "Message body"))
    }

    func testAncestorsAreReadOnlyAsFarAsNeeded() {
        var read = 0
        let roles: [String?] = ["AXGroup", "AXWebArea", "AXToolbar", "AXWindow"]
        let lazy = roles.lazy.map { role -> String? in read += 1; return role }
        XCTAssertTrue(isCompletionTarget(role: "AXTextField", subrole: nil, ancestorRoles: lazy,
                                         description: nil, identifier: nil))
        XCTAssertEqual(read, 2)
    }

    func testOnlyTwelveAncestorsCount() {
        let far = [String?](repeating: "AXGroup", count: 12) + ["AXWebArea"]
        XCTAssertFalse(target("AXTextField", ancestors: far))
        let near = [String?](repeating: "AXGroup", count: 11) + ["AXWebArea"]
        XCTAssertTrue(target("AXTextField", ancestors: near))
    }

    func testFocusIsNotReadInExcludedAppsOrBehindSecureInput() {
        XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: "com.apple.TextEdit"))
        XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: nil))
        XCTAssertFalse(focusReadable(secureInput: true, bundleIdentifier: "com.apple.TextEdit"))
        for app in ["com.apple.Terminal", "com.googlecode.iterm2", "com.mitchellh.ghostty",
                    "org.tsuzuki.lab", "com.apple.systempreferences", "com.1password.1password",
                    "com.apple.Passwords", "com.microsoft.rdc.macos", "com.apple.dt.Xcode",
                    "com.microsoft.VSCode", "com.todesktop.230313mzl4w4u92", "com.jetbrains.pycharm"] {
            XCTAssertFalse(focusReadable(secureInput: false, bundleIdentifier: app), app)
        }
    }

    func testSystemUtilitiesAreSkippedWithoutAPrivacyHold() {
        for app in ["com.apple.finder", "com.apple.Spotlight", "com.apple.systempreferences"] {
            XCTAssertFalse(focusReadable(secureInput: false, bundleIdentifier: app), app)
            XCTAssertNil(privacyHold(bundleIdentifier: app) { nil }, app)
        }

        for app in ["com.apple.TextEdit", "com.apple.Safari", "com.google.Chrome"] {
            XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: app), app)
        }
        XCTAssertTrue(target("AXComboBox", ancestors: ["AXWebArea"]))
    }

    func testPrivateChromiumWindowsAreNotRead() {
        let chrome = "com.google.Chrome"
        for title in ["Example - Google Chrome (Incognito)", "Example - Google Chrome（シークレット モード）",
                      "Example - Google Chrome (Guest)"] {
            XCTAssertFalse(focusReadable(secureInput: false, bundleIdentifier: chrome, windowTitle: { title }), title)
        }
        for title in ["Example - Google Chrome", "Inbox (3) - Google Chrome", "Example - Google Chrome - Yoh", ""] {
            XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: chrome, windowTitle: { title }), title)
        }
        XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: chrome, windowTitle: { nil }))
        XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: "com.apple.TextEdit",
                                    windowTitle: { "Notes (draft)" }))
    }

    func testPrivateSafariWindowsAreNotRead() {
        let safari = "com.apple.Safari"
        for title in ["スタートページ、プライベートブラウズ", "Start Page, Private Browsing",
                      "受信トレイ - Gmail、プライベートブラウズ"] {
            XCTAssertFalse(focusReadable(secureInput: false, bundleIdentifier: safari, windowTitle: { title }), title)
        }
        for title in ["受信トレイ - yoh@example.com - Gmail", "Private Browsing tips", "Notes (draft)", ""] {
            XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: safari, windowTitle: { title }), title)
        }
        XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: safari, windowTitle: { nil }))
        XCTAssertTrue(focusReadable(secureInput: false, bundleIdentifier: "com.apple.TextEdit",
                                    windowTitle: { "Start Page, Private Browsing" }))
    }

    func testFieldsThatTakeOnlyTheirValueAreWritable() {
        XCTAssertTrue(fieldTakesText(selectedTextSettable: true, valueSettable: true))
        XCTAssertTrue(fieldTakesText(selectedTextSettable: true, valueSettable: false))
        // Messages: AXSelectedText refuses, AXValue is taken.
        XCTAssertTrue(fieldTakesText(selectedTextSettable: false, valueSettable: true))
        XCTAssertFalse(fieldTakesText(selectedTextSettable: false, valueSettable: false))
    }

    func testCaretMustBeCollapsedAndInTheText() {
        XCTAssertEqual(collapsedCaret(textLength: 5, location: 5, length: 0), 5)
        XCTAssertEqual(collapsedCaret(textLength: 0, location: 0, length: 0), 0)
        XCTAssertNil(collapsedCaret(textLength: 5, location: 2, length: 1))
        XCTAssertNil(collapsedCaret(textLength: 5, location: 6, length: 0))
        XCTAssertNil(collapsedCaret(textLength: 5, location: -1, length: 0))
        XCTAssertNil(collapsedCaret(textLength: 20_001, location: 0, length: 0))
        XCTAssertEqual(collapsedCaret(textLength: 20_000, location: 0, length: 0), 0)
    }

    func testChromiumIsKnownByItsFramework() {
        XCTAssertTrue(isChromiumFrameworks(["Sparkle.framework", "Google Chrome Framework.framework"]))
        XCTAssertTrue(isChromiumFrameworks(["Electron Framework.framework"]))
        XCTAssertTrue(isChromiumFrameworks(["MSWebView2.framework"]))
        XCTAssertFalse(isChromiumFrameworks(["Sparkle.framework", "WebKit.framework"]))
        XCTAssertFalse(isChromiumFrameworks([]))
    }

    func testAppsAreWokenOnlyWhenTheyHideTheirFields() {
        XCTAssertTrue(shouldWakeAccessibility(focus: nil, isChromium: { true }))
        XCTAssertFalse(shouldWakeAccessibility(focus: nil, isChromium: { false }))
        // Keynote and Pages: a canvas with nothing but scroll bars.
        XCTAssertTrue(shouldWakeAccessibility(
            focus: ("AXScrollArea", ["AXScrollBar", "AXScrollBar"]), isChromium: { XCTFail(); return false }))
        XCTAssertFalse(shouldWakeAccessibility(focus: ("AXScrollArea", ["AXScrollBar", "AXTextArea"]), isChromium: { true }))
        XCTAssertFalse(shouldWakeAccessibility(focus: ("AXScrollArea", nil), isChromium: { true }))
        XCTAssertFalse(shouldWakeAccessibility(focus: ("AXTextArea", []), isChromium: { true }))
    }

    /// A Chromium app still starting can miss the request (ChatGPT, asked right after launch).
    func testAnAppWithoutFocusIsAskedAgainAfterAWhile() {
        XCTAssertTrue(mayAskToWake(lastAsked: nil, now: 100, hasFocus: false))
        XCTAssertTrue(mayAskToWake(lastAsked: nil, now: 100, hasFocus: true))
        XCTAssertFalse(mayAskToWake(lastAsked: 100, now: 102, hasFocus: false))
        XCTAssertTrue(mayAskToWake(lastAsked: 100, now: 103, hasFocus: false))
        XCTAssertFalse(mayAskToWake(lastAsked: 100, now: 200, hasFocus: true))
    }

    func testFieldHiddenInAFocusedButtonIsFound() {
        // Muse: the caret's text leaf, then the text area that holds it.
        let nodes = ["AXStaticText": false, "AXTextArea": true]
        func find(_ focused: String, _ candidates: [String], focus: [String: Bool]) -> String? {
            hiddenField(focusedRole: focused, candidates: { candidates },
                        role: { $0 }, isFocused: { focus[$0] == true })
        }
        XCTAssertEqual(find("AXButton", ["AXStaticText", "AXTextArea"], focus: nodes), "AXTextArea")
        // An empty field: the caret is in the field itself.
        XCTAssertEqual(find("AXButton", ["AXTextArea"], focus: nodes), "AXTextArea")
        // A button with the focus while the selection is left in a field that lost it.
        XCTAssertNil(find("AXButton", ["AXStaticText", "AXTextArea"], focus: [:]))
        XCTAssertNil(find("AXButton", [], focus: nodes))
    }

    func testCaretIsNotReadUnlessAButtonHasTheFocus() {
        let found: String? = hiddenField(focusedRole: "AXTextArea", candidates: { XCTFail(); return [] },
                                         role: { $0 }, isFocused: { _ in true })
        XCTAssertNil(found)
    }
}
