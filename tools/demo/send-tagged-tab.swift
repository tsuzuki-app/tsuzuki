import AppKit
import Carbon
import CoreGraphics
import Darwin

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(EXIT_FAILURE)
}

let arguments = CommandLine.arguments
guard arguments.count == 2 || (arguments.count == 4 && arguments[2] == "--text") else {
    fail("Usage: swift tools/demo/send-tagged-tab.swift FRONTMOST_BUNDLE_ID [--text TEXT]")
}
let bundleID = arguments[1]
let text = arguments.count == 4 ? arguments[3] : nil
if let text {
    guard !text.isEmpty, text.unicodeScalars.allSatisfy({ scalar in
        switch scalar.properties.generalCategory {
        case .control, .lineSeparator, .paragraphSeparator: return false
        default: return true
        }
    }) else { fail("Test text must be non-empty and contain no control characters or line breaks.") }
}

guard let editor = NSWorkspace.shared.frontmostApplication, editor.bundleIdentifier == bundleID else {
    fail("The requested editor is not frontmost: \(bundleID)")
}
guard !IsSecureEventInputEnabled(), CGPreflightPostEventAccess() else {
    fail("Posting keys requires Accessibility access and a non-secure input field.")
}
guard let source = CGEventSource(stateID: .combinedSessionState) else {
    fail("Could not create the test keyboard event source.")
}

func postKey(_ key: Int, marker: Int64, text: ArraySlice<UInt16> = []) {
    guard let down = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(key), keyDown: true),
          let up = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(key), keyDown: false) else {
        fail("Could not create the test keyboard events.")
    }
    for event in [down, up] {
        event.flags = []
        event.setIntegerValueField(.eventSourceUserData, value: marker)
        if !text.isEmpty {
            text.withUnsafeBufferPointer {
                event.keyboardSetUnicodeString(stringLength: $0.count, unicodeString: $0.baseAddress)
            }
        }
    }
    guard NSWorkspace.shared.frontmostApplication?.processIdentifier == editor.processIdentifier,
          !IsSecureEventInputEnabled() else {
        fail("The frontmost editor changed or secure input is active.")
    }
    down.post(tap: .cghidEventTap)
    up.post(tap: .cghidEventTap)
}

if let text {
    // A keyboard event can carry at most 20 UTF-16 units. Keep surrogate pairs together.
    let units = Array(text.utf16)
    var start = 0
    while start < units.count {
        var end = min(start + 20, units.count)
        if end < units.count, UTF16.isLeadSurrogate(units[end - 1]) { end -= 1 }
        postKey(kVK_ANSI_A, marker: 0x5453_5454, text: units[start..<end]) // "TSTT"
        start = end
    }
} else {
    postKey(kVK_Tab, marker: 0x5453_5442) // "TSTB"
}

// Posted events can be lost if the process exits right away.
usleep(100_000)
