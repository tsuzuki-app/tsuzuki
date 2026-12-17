# Tsuzuki on macOS

**English** · [日本語](README.ja.md) · [Tsuzuki](../../README.md)

The macOS shell (macOS 13 or later) is written in Swift. It reads the focused field, draws the suggestion at the caret, inserts it on Tab, and captures the window for local OCR. The [Rust core](../../core/README.md) engine, reached through UniFFI, produces the suggestions. The shell stores no text and writes no logs. The only log is an opt-in state log for testing, enabled by an environment variable, which contains neither text nor keys (see the [testing procedure](../../docs/gui-testing.md)). For installation and current downloads, use the [website](https://tsuzuki-app.github.io/) or [GitHub Releases](https://github.com/tsuzuki-app/tsuzuki/releases).

## macOS integration

- **Field capture.** `AXUIElement` gives the focused element, text, selection, and range rectangles. WebKit apps such as Safari and Mail use text markers. Muse wraps its input in an `AXButton`, so the shell follows text markers into the hidden text area.
- **Key events.** `CGEventTap`, active so that Tab can be consumed. It needs the Accessibility and Input Monitoring permissions.
- **Japanese and other input methods.** Apps whose fields answer `AXTextInputMarkedRange` (TextEdit, Safari) tell the shell whether text is being composed. Apps that do not (Pages, Keynote, Chrome) are handled by inferring composition from keystrokes.
- **Overlay and insertion.** A non-activating `NSPanel` that ignores the mouse shows the suggestion. Insertion sets `AXSelectedText` first and falls back to the pasteboard and Cmd+V with restoration.
- **Window image.** ScreenCaptureKit (needs Screen Recording) and Vision OCR.
- **Other.** Keychain for secrets, an `NSStatusItem` in an agent app (`LSUIElement`), the welcome screen in WKWebView, and `SMAppService` for start at sign-in.
- **Storage.** `~/Library/Application Support/Tsuzuki` holds `config.toml` and `MEMORY.md`.

### Things to know

- **Permissions.** Accessibility, Input Monitoring, and Screen Recording are three separate grants tied to the code signature, so development builds need a stable signing identity (below).
- **Distribution.** The app cannot be sandboxed. For distribution outside the Mac App Store, build a Developer ID signed and notarized DMG.
- **Coordinates.** Accessibility uses a top-left origin and AppKit a bottom-left one. Check multiple displays and Retina scaling.
- **Chromium and Electron.** Fields in the page are not exposed until the shell sets `AXEnhancedUserInterface` (`AXManualAccessibility` does not work in Chrome 158). See [Diagnose another app’s text input](#diagnose-another-apps-text-input). A request for Chromium to expose the composition range is filed as [issue 595844762](https://issues.chromium.org/issues/595844762).
- **Terminals.** Accessibility is mostly unavailable, so they are unsupported.
- **CI.** `macos.yml` runs `swift test` and builds the app. Native behavior can only be verified on a real Mac.

## Build on a Mac

Install Xcode or the Command Line Tools, then run from the repository root:

```sh
bash platforms/macos/build-prototype.sh "$PWD/target/TsuzukiLab.app"
open "$PWD/target/TsuzukiLab.app"
```

This is a development build. It signs with the Apple Development certificate in your keychain. A free certificate works (no paid developer account needed): in Xcode sign in with your Apple ID, then Settings → Accounts → Manage Certificates → "+" → Apple Development. If the certificate shows as invalid, add the [Apple WWDR intermediate certificate (G3)](https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer) to the login keychain. To use another certificate, set `TSUZUKI_CODESIGN_IDENTITY` to its name or hash, or to `-` for ad-hoc signing.

With a certificate, the Team ID keeps the Accessibility grant and the Keychain "Always Allow" across rebuilds. With ad-hoc signing the Accessibility grant is tied to the bundle ID (`org.tsuzuki.lab`) and survives, but Keychain asks again after every rebuild. After switching signing methods, clear the old grant once:

```sh
tccutil reset Accessibility org.tsuzuki.lab
```

If a rebuild still loses the grant, allow the app again in System Settings and report it in [GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues).

## Build a DMG

This makes a DMG where you drag the app to Applications. `scripts/make-art.swift` draws the icon and background, and Finder's AppleScript lays out the window (Finder opens briefly during the build).

```sh
bash platforms/macos/scripts/make-dmg.sh
```

The result is `target/Tsuzuki.dmg` (pass another path as the first argument). The script builds the app and signs it with the current development certificate. Set `TSUZUKI_SKIP_BUILD=1` to skip the rebuild.

The old `v0.1.2` DMG was a development build without Developer ID signing and notarization. This section is for building your own DMG, not installing the current release. For official installer verification, see the [release guide](../../docs/releasing.md#verify-downloads-from-github-releases).

For a distributable DMG, install a [Developer ID Application certificate and private key](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/) in your keychain. Save the [notarization credentials](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow) with `xcrun notarytool store-credentials Tsuzuki`. Use the signing identity name or fingerprint from `security find-identity -v -p codesigning`.

```sh
TSUZUKI_DMG_SIGN_IDENTITY='Developer ID Application: Your Name (TEAMID)' \
TSUZUKI_NOTARY_PROFILE=Tsuzuki \
  bash platforms/macos/scripts/make-dmg.sh target/Tsuzuki-notarized.dmg
```

The script signs the app inside the DMG with the hardened runtime, signs the DMG, and submits it to Apple. After approval it staples and validates the ticket.

## Connect to an AI service (ChatGPT first)

ChatGPT is the default provider. Choose **Getting started** from the Tsuzuki menu bar menu to open the welcome screen.

1. Under **Connect to AI**, choose **Sign in with ChatGPT Plus/Pro**, sign in in your browser, and return to Tsuzuki. Choose a model and select **Next** to verify the connection.
2. In **About you**, add optional memory or select **Skip**.
3. In **Almost done**, grant Accessibility and Screen Recording, review what Tsuzuki sends, and select **Allow sending and continue**. On the last screen, select **Start using Tsuzuki**.

Tsuzuki keeps the sign-in in Keychain across restarts. To disconnect, reopen **Getting started** and select **Disconnect**.

The color of the three dots in the menu bar shows the state, by the same rules as the Windows tray: teal when working, gray when idle, yellow when paused, red on an error. The dots bounce while a suggestion is being fetched, and a check appears for five seconds when sensitive information was masked. Hover over the icon for a description. If Accessibility is missing or revoked, a notification card appears below the Tsuzuki icon in the menu bar. Tokens and text are never shown.

### API keys (optional)

In **Getting started**, open **Connect to AI** and choose a service under **API connection**. Enter your API key and select **Save key**, then choose a model and select **Next** to verify the connection. Finish the remaining steps to apply your settings.

Tsuzuki stores the key in Keychain for the selected endpoint. It saves the connection settings in `~/Library/Application Support/Tsuzuki/config.toml`. To remove a saved key, return to the same service and base URL and select **Delete**.

## Memory (MEMORY.md)

In **Getting started**, open **About you** to write or paste notes about your writing style, terminology, or background. Select **Save and continue** to save them, or **Skip** to leave this optional step blank. You can reopen the guide to edit your notes.

Tsuzuki saves your notes as plain text in `~/Library/Application Support/Tsuzuki/MEMORY.md` and uses them as context when generating suggestions. You can also edit this plain-text file directly. Tsuzuki uses whole lines from the start of the file, up to about 4,000 characters in English or 2,000 in Japanese. It masks detected sensitive text and omits the memory if it cannot safely mask it.

## Window image and OCR

Window images require macOS 14 or later and Screen Recording permission. When image capture is enabled, Tsuzuki can attach an image of the window containing the input field. In supported browsers the image is limited to the focused page area. If its bounds cannot be determined reliably, Tsuzuki sends text only; it does not fall back to the whole browser window.

- **OCR and redaction run on your Mac.** Tsuzuki masks detected sensitive text before sending the image to the AI service. If cropping, OCR, or redaction fails, the request uses text only.
- **Screen Recording permission.** The welcome guide requires Accessibility and Screen Recording before you can continue. If macOS asks you to reopen Tsuzuki after granting access, the guide resumes on the same step. If you completed the guide earlier, the system asks once at launch.
- **Timing.** Measured on a Mac, a full 1280×800 screen of text (Japanese and English, about 30 lines) takes about 0.16 s to recognize. Capture plus OCR is cut off after 4 s, and that suggestion then uses text only. The first Vision use on a Mac can take tens of seconds to prepare the model, so the app warms it up with a small image at launch. Only one capture runs at a time.

## Automated tests

The decisions that depend on values read through Accessibility are in `Logic/ShellLogic.swift`, and they can be tested without the app or the Accessibility permission. They cover field qualification, text and caret computation, the WebKit text-marker path, composition inference for Japanese input, insertion, the welcome-screen agreement, and the menu bar state. `main.swift` only reads AX values and passes them on. Put a changed decision there and add tests in `Tests/ShellLogicTests`.

```sh
swift test --package-path platforms/macos
```

This needs Xcode (the Command Line Tools alone lack XCTest). The `macos.yml` GitHub Actions workflow runs the same tests before the build.

## Check behavior

The cases per application and how to use the state log (`TSUZUKI_STATE_LOG`) are in the [testing procedure](../../docs/gui-testing.md).

1. When the app starts, suggestions begin automatically. If Accessibility is required, follow the notification card to grant permission in System Settings, then choose **Resume suggestions** from the menu.
2. Open TextEdit or a new note, and type with a keyboard layout such as ABC. A suggestion should appear after a short wait, also in the middle of text when the caret is at the end of a line. The shell also passes the text after the caret (up to 2,000 characters), and the core stops completing when the same line has text after the caret.
3. Check that a physical Tab inserts the suggestion once, and that Esc, moving the caret, selecting text, or switching apps removes it. Tab behaves normally when no suggestion is showing.
4. Switch to an input method such as Japanese. The suggestion should disappear during conversion (while unconfirmed text exists) and return after confirmation. The shell uses `AXTextInputMarkedRange`; for apps that do not return it (Pages, Keynote, Chrome), it infers composition from keystrokes (see the known limitations).
5. Pause with **Pause suggestions** in the menu and resume with **Resume suggestions** (the menu follows the system language). Pausing persists across launches. **Quit Tsuzuki** quits.

### Known limitations

- Single-line fields outside web pages, such as the search field of a native app, are not completed because they cannot be told apart from an address bar. Multi-line fields (Notes, TextEdit) and fields in web pages are completed. In web pages, `role="combobox"` search fields (such as Google Search) are also completed when they are writable.
- Outside web pages, fields whose description or identifier contains `url`, `address`, or `location` as a word are also skipped.
- While an input method such as Japanese is on, completion runs only when nothing is being composed. TextEdit and Safari (AppKit and WebKit) answer the composition range (`AXTextInputMarkedRange`). Pages, Keynote, and Chrome (Chromium, Electron) do not, so the shell infers it from keystrokes: typing a character counts as composing, and Return to confirm, the field returning to its content from before typing, a click, or a move to another field ends it. If you confirm without Return, completion stays off until the next Return or click. Checked in Keynote, Pages, and Chrome.

## Diagnose another app’s text input

Hold Option as you open the Tsuzuki menu in the menu bar and choose **Diagnose text input (after 3 seconds)**. Within 3 seconds, switch to the affected app and focus the field. The report shows the field type, whether it can be edited, the text length, the selection, and the caret rectangle. Review the report, then choose **Copy report** if you want to share it with support. The report contains no typed text.

For Chrome, the probe sets `AXEnhancedUserInterface` at the start, which exposes the fields (the return value -25208 is still effective; `AXManualAccessibility` fails with -25205 in Chrome 158). In a Chromium contenteditable the rectangle of a character range is empty, so the rectangle comes from the text leaf of the preceding character. `AXSelectedTextRange` offsets do not count the newline between blocks, so they are matched against `AXValue`. A block end and the next block start (including an empty line) share one offset and cannot be told apart, so the probe prints `caret rect usable via: ambiguous (block boundary)`. Open `probe-contenteditable.html?c=paras` and similar to get test pages per structure (the title holds the expected caret position). Post results to [GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues).

### Check the caret during IME composition (manual)

This is hard to automate, so check it on a real Mac. The test page is `platforms/macos/probe-contenteditable.html` (`?c=base`, `?c=ja`, and so on).

1. Open the test page in Chrome and click the field. Switch the input source to a Japanese input method or similar.
2. Type unconfirmed text (for example "にほん") and, without confirming or converting, hold Option as you open the Tsuzuki menu and choose **Diagnose text input (after 3 seconds)**. Return to Chrome within 3 seconds so the field has focus.
3. Record the `selection` position and length, the `caret rect usable via:` route, and the caret rectangle. During composition, also check whether the AX selection includes the unconfirmed text and whether the caret is at its end or start.
4. Pick a conversion candidate to confirm, probe again, and record the same items.
5. Compare with what you see: the on-screen caret, or the end of the unconfirmed text's underline, should match the right edge of the rectangle (x + width). You can take a screenshot and overlay the rectangle.
6. Post the results to [GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues). Trying the same steps in TextEdit and Safari gives a comparison.

Completion stops while unconfirmed text exists (a separate behavior from check 4 above).
