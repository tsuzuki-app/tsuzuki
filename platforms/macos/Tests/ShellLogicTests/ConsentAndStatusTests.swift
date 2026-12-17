import XCTest
@testable import ShellLogic

final class ConsentTests: XCTestCase {
    private var defaults: UserDefaults!
    private let suite = "org.tsuzuki.tests.consent"

    override func setUp() {
        defaults = UserDefaults(suiteName: suite)
        defaults.removePersistentDomain(forName: suite)
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suite)
    }

    func testNoConsentUntilRecorded() {
        XCTAssertFalse(Consent.given(in: defaults))
        Consent.record(true, in: defaults)
        XCTAssertTrue(Consent.given(in: defaults))
        Consent.record(false, in: defaults)
        XCTAssertFalse(Consent.given(in: defaults))
    }

    func testKeyIsKept() {
        // Users who agreed before must not be asked again.
        XCTAssertEqual(Consent.key, "shareConsent")
        defaults.set(true, forKey: "shareConsent")
        XCTAssertTrue(Consent.given(in: defaults))
    }

    func testGuideArguments() {
        XCTAssertEqual(Consent.value(fromArguments: #"{"value":true}"#), true)
        XCTAssertEqual(Consent.value(fromArguments: #"{"value":false}"#), false)
        XCTAssertNil(Consent.value(fromArguments: "{}"))
        XCTAssertNil(Consent.value(fromArguments: #"{"value":1}"#))
        XCTAssertNil(Consent.value(fromArguments: #"{"value":"true"}"#))
        XCTAssertNil(Consent.value(fromArguments: "true"))
        XCTAssertNil(Consent.value(fromArguments: "not json"))
    }

    func testLaunch() {
        XCTAssertEqual(launchStep(engineRunning: true, welcomed: false), .showGuide)
        XCTAssertEqual(launchStep(engineRunning: true, welcomed: true), .startCompletion)
        XCTAssertEqual(launchStep(engineRunning: false, welcomed: true), .nothing)
        XCTAssertEqual(launchStep(engineRunning: true, welcomed: true, resumeGuide: true), .showGuide)
    }

    func testScreenRecordingRestartKeepsOnlyConnectionPreferences() {
        XCTAssertFalse(ScreenRecordingResume.record(fromArguments: "{}", in: defaults))
        XCTAssertNil(ScreenRecordingResume.connection(in: defaults))
        let args = #"{"connection":{"provider":"openai","model":"example","base_url":"https://example.com","key":"secret"},"value":true}"#
        XCTAssertTrue(ScreenRecordingResume.record(fromArguments: args, in: defaults))
        XCTAssertEqual(ScreenRecordingResume.connection(in: UserDefaults(suiteName: suite)!), [
            "provider": "openai", "model": "example", "base_url": "https://example.com",
        ])
        XCTAssertFalse(Consent.given(in: defaults))
        ScreenRecordingResume.clear(in: defaults)
        XCTAssertNil(ScreenRecordingResume.connection(in: defaults))
    }

    func testNothingStartsWithoutConsent() {
        // Accessibility is not even asked about, so its prompt never comes first.
        XCTAssertEqual(startCheck(interactive: true, consentGiven: false) { XCTFail("asked"); return true },
                       .needsConsent(showGuide: true))
        XCTAssertEqual(startCheck(interactive: false, consentGiven: false) { XCTFail("asked"); return true },
                       .needsConsent(showGuide: false))
    }

    func testAccessibilityAfterConsent() {
        XCTAssertEqual(startCheck(interactive: true, consentGiven: true) { false }, .needsAccessibility)
        XCTAssertEqual(startCheck(interactive: false, consentGiven: true) { false }, .needsAccessibility)
        XCTAssertEqual(startCheck(interactive: false, consentGiven: true) { true }, .proceed)
    }

    func testAccessibilitySettingsPaneFollowsMacOSVersion() {
        for (major, minor, patch, key) in [
            (26, 5, 0, "accessibilitySettingsPane"),
            (27, 0, 0, "deviceControlSettingsPane"),
            (27, 2, 1, "deviceControlSettingsPane"),
            (27, 3, 0, "accessibilitySettingsPane"),
            (28, 0, 0, "accessibilitySettingsPane"),
        ] {
            let version = OperatingSystemVersion(majorVersion: major, minorVersion: minor, patchVersion: patch)
            XCTAssertEqual(accessibilitySettingsPaneKey(for: version), key)
        }
    }
}

final class MenuBarTests: XCTestCase {
    func testFieldStatusIsToldOnlyOfChanges() {
        var tracker = FieldStatusTracker()
        XCTAssertTrue(tracker.update(pid: 10, hasField: false))
        XCTAssertFalse(tracker.update(pid: 10, hasField: false))
        XCTAssertTrue(tracker.update(pid: 10, hasField: true))
        XCTAssertFalse(tracker.update(pid: 10, hasField: true))
        XCTAssertTrue(tracker.update(pid: 11, hasField: true))
        // Moving between a normal and a private window of the same browser is a change too.
        XCTAssertTrue(tracker.update(pid: 11, hasField: false, hold: .privateWindow))
        XCTAssertFalse(tracker.update(pid: 11, hasField: false, hold: .privateWindow))
        XCTAssertTrue(tracker.update(pid: 11, hasField: false))
    }

    func testPrivacyHoldNamesPasswordManagersAndPrivateWindowsOnly() {
        XCTAssertEqual(privacyHold(bundleIdentifier: "com.1password.1password", windowTitle: { nil }),
                       .passwordManager)
        XCTAssertEqual(privacyHold(bundleIdentifier: "com.google.Chrome",
                                   windowTitle: { "Example - Google Chrome (Incognito)" }), .privateWindow)
        XCTAssertNil(privacyHold(bundleIdentifier: "com.google.Chrome",
                                 windowTitle: { "Example - Google Chrome" }))
        XCTAssertNil(privacyHold(bundleIdentifier: "com.apple.Terminal", windowTitle: { nil }))
        XCTAssertNil(privacyHold(bundleIdentifier: "com.apple.Safari", windowTitle: { "Example (Private)" }))
        XCTAssertEqual(privacyHold(bundleIdentifier: "com.apple.Safari",
                                   windowTitle: { "スタートページ、プライベートブラウズ" }), .privateWindow)
        XCTAssertEqual(privacyHold(bundleIdentifier: "com.apple.Safari", secureInput: true, windowTitle: { nil }),
                       .passwordField)
        XCTAssertNil(privacyHold(bundleIdentifier: "com.apple.Terminal", secureInput: true, windowTitle: { nil }))
        XCTAssertTrue(excludedApps.isSuperset(of: passwordManagerApps))
        XCTAssertTrue(webBrowsers.isSuperset(of: chromiumBrowsers))
        XCTAssertTrue(webBrowsers.contains("com.apple.Safari"))
    }

    func testStartItem() {
        XCTAssertEqual(startItemTitle(running: false, paused: true, pause: "Pause", resume: "Resume"), "Resume")
        XCTAssertEqual(startItemTitle(running: true, paused: false, pause: "Pause", resume: "Resume"), "Pause")
        XCTAssertEqual(startItemTitle(running: true, paused: true, pause: "Pause", resume: "Resume"), "Resume")
    }
}
