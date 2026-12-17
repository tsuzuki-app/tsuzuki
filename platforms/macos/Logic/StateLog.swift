import Foundation

/// The status icon's state, from the dot colors the core gives (core/src/status.rs).
func iconStateName(colors: [UInt32]) -> String {
    switch colors.first {
    case 0x8A8F98: return "gray"
    case 0xD4B000: return "paused"
    case 0xE34B4B: return "error"
    case nil: return "-"
    default: return "active"
    }
}

/// What the shell did, written to a file so that a test can be judged without seeing the screen
/// (see docs/testing.md). Off unless a path is given. Callers pass app identifiers, roles,
/// lengths, rectangles and state names, never text from a field or the keys typed.
final class StateLog {
    private let path: String?
    private var last: [String: String] = [:]
    private let time: DateFormatter

    init(path: String?) {
        self.path = path?.isEmpty == false ? path : nil
        time = DateFormatter()
        time.locale = Locale(identifier: "en_US_POSIX")
        time.dateFormat = "HH:mm:ss.SSS"
    }

    var isOn: Bool { path != nil }

    /// Appends a line. With a `state` name, the line is skipped while it repeats the last one
    /// written under that name, so that polling does not fill the file.
    func write(_ line: @autoclosure () -> String, app: @autoclosure () -> String?, state: String? = nil) {
        guard let path else { return }
        let entry = "\(app() ?? "-") \(line())"
        if let state {
            if last[state] == entry { return }
            last[state] = entry
        }
        let data = Data("\(time.string(from: Date())) \(entry)\n".utf8)
        if !FileManager.default.fileExists(atPath: path) {
            FileManager.default.createFile(atPath: path, contents: nil,
                                           attributes: [.posixPermissions: 0o600])
        }
        guard let file = FileHandle(forWritingAtPath: path) else { return }
        defer { try? file.close() }
        _ = try? file.seekToEnd()
        try? file.write(contentsOf: data)
    }
}
