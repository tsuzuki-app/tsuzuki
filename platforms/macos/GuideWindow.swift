import AppKit
import ApplicationServices
import ServiceManagement
import WebKit

/// The window of the first-run guide: the same page as on Windows (ui/settings/welcome.html), in
/// a web view. The page's files come from the core through the `tsuzuki` scheme, and its
/// messages (`window.ipc.postMessage`) go to the core's page backend.
final class GuideWindow: NSObject, WKURLSchemeHandler, WKScriptMessageHandler, WKNavigationDelegate,
    NSWindowDelegate, PageCallbacks, PageReply
{
    /// Whether the user agreed to send text to the AI service. The Windows installer asks this;
    /// there is no installer on a Mac, so the guide does.
    static var consentGiven: Bool { Consent.given() }

    private static let scheme = "tsuzuki"
    private let window: NSWindow
    private let webView: WKWebView
    private let accessibilitySettingsPane: String
    private let firstRun: Bool
    private var triedScreenCapture = false
    private var page: Page?
    private var schemeHandler: SchemeHandlerBox?
    private let onClosed: () -> Void
    private let reopen: () -> Void

    /// `reopen` shows the guide again after this window closed (the page asked for it).
    init(engine: Engine, language: String, onClosed: @escaping () -> Void, reopen: @escaping () -> Void) {
        self.onClosed = onClosed
        self.reopen = reopen
        firstRun = !engine.welcomed()
        accessibilitySettingsPane = localeText(language: language, key: accessibilitySettingsPaneKey())
        let configuration = WKWebViewConfiguration()
        let controller = WKUserContentController()
        controller.addUserScript(WKUserScript(
            source: "window.ipc = { postMessage: function (m) { window.webkit.messageHandlers.ipc.postMessage(m); } };",
            injectionTime: .atDocumentStart, forMainFrameOnly: true))
        configuration.userContentController = controller
        let handler = SchemeHandlerBox()
        configuration.setURLSchemeHandler(handler, forURLScheme: Self.scheme)
        schemeHandler = handler
        webView = GuideWebView(frame: .zero, configuration: configuration)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1000, height: 720),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        super.init()
        controller.add(WeakScriptHandler(self), name: "ipc")
        webView.navigationDelegate = self
        window.title = "Tsuzuki"
        window.contentView = webView
        window.delegate = self
        window.isReleasedWhenClosed = false
        handler.target = self
        window.center()
        page = engine.openPage(callbacks: self, language: language)
        webView.load(URLRequest(url: URL(string: "\(Self.scheme)://app/welcome.html")!))
    }

    func show() {
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
    }

    func windowWillClose(_ notification: Notification) {
        webView.configuration.userContentController.removeScriptMessageHandler(forName: "ipc")
        page?.close()
        page = nil
        onClosed()
    }

    // MARK: Files of the page

    func webView(_ webView: WKWebView, start urlSchemeTask: WKURLSchemeTask) {
        let path = urlSchemeTask.request.url?.path ?? ""
        let found = pageAsset(path: path)
        let status = found == nil ? 404 : 200
        let headers = [
            "Content-Type": found?.contentType ?? "text/plain; charset=utf-8",
            // 'self' alone does not match a custom scheme in WebKit, so the scheme is named.
            "Content-Security-Policy": pageContentSecurityPolicy()
                .replacingOccurrences(of: "'self'", with: "'self' \(Self.scheme):"),
            "X-Content-Type-Options": "nosniff",
            "Cache-Control": "no-store",
        ]
        if let url = urlSchemeTask.request.url,
           let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: headers) {
            urlSchemeTask.didReceive(response)
            urlSchemeTask.didReceive(found?.body ?? Data("Not found".utf8))
            urlSchemeTask.didFinish()
        } else {
            urlSchemeTask.didFailWithError(URLError(.badURL))
        }
    }

    func webView(_ webView: WKWebView, stop urlSchemeTask: WKURLSchemeTask) {}


    /// The page stays on its own address.
    func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        decisionHandler(navigationAction.request.url?.scheme == Self.scheme ? .allow : .cancel)
    }

    // MARK: Messages

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard let text = message.body as? String else { return }
        page?.handle(message: text, reply: self)
    }

    func reply(json: String) {
        DispatchQueue.main.async { [weak self] in
            self?.webView.evaluateJavaScript("window.tsuzukiReply(\(json))", completionHandler: nil)
        }
    }

    /// The permissions page polls after the user returns from System Settings (including a
    /// relaunch). Exercise real capture once while the guide is still in front, without running
    /// a completion. Never capture another app to warm up the permission.
    private func tryScreenCapture() {
        guard firstRun, !triedScreenCapture, page != nil, window.isKeyWindow, window.isVisible,
              let id = UInt32(exactly: window.windowNumber), id != 0 else { return }
        triedScreenCapture = true
        WindowCapture.discardGuideFrame(windowID: id)
    }

    // MARK: What only the shell can do

    func autostartEnabled() -> Bool {
        SMAppService.mainApp.status == .enabled
    }

    func setAutostart(enabled: Bool) -> String? {
        do {
            if enabled { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            return nil
        } catch {
            return "The startup setting could not be changed: \(error.localizedDescription)"
        }
    }

    func openUrl(url: String) -> String? {
        guard let target = URL(string: url), target.scheme == "https" || target.scheme == "http" else {
            return "The address is not valid."
        }
        return onMain { NSWorkspace.shared.open(target) ? nil : "The browser could not be opened." }
    }

    func closeWindow() {
        // The page sends this after saving and marking setup complete.
        ScreenRecordingResume.clear()
        DispatchQueue.main.async { [weak self] in self?.window.close() }
    }

    func openWelcome() {
        DispatchQueue.main.async { [weak self] in
            self?.window.close()
            self?.reopen()
        }
    }

    func platformState() -> String {
        var state: [String: Any] = ["name": "macos", "consent": Self.consentGiven, "accessibility": AXIsProcessTrusted()]
        state["accessibility_settings_pane"] = accessibilitySettingsPane
        state["screen_recording_resume"] = ScreenRecordingResume.connection()
        return json(state)
    }

    func platformAction(name: String, argsJson: String) throws -> String {
        switch name {
        case "accessibility":
            return json(AXIsProcessTrusted())
        case "request_accessibility":
            // Shows the system's prompt, which leads to System Settings.
            let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
            _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
            return "null"
        case "screen_recording":
            let granted = CGPreflightScreenCaptureAccess()
            if granted {
                DispatchQueue.main.async { [weak self] in self?.tryScreenCapture() }
            }
            return json([
                "granted": granted,
                "asked": ScreenCaptureAsked.value(),
            ])
        case "request_screen_recording":
            guard !CGPreflightScreenCaptureAccess() else { return "null" }
            // macOS can relaunch the app as soon as the user grants access in System Settings.
            guard ScreenRecordingResume.record(fromArguments: argsJson) else {
                throw TsuzukiError.Failed(message: "Could not save setup progress.")
            }
            if ScreenCaptureAsked.value() {
                if let pane = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
                    DispatchQueue.main.async { NSWorkspace.shared.open(pane) }
                }
                return "null"
            }
            // Leave the first prompt in front so the user can open Settings from it.
            ScreenCaptureAsked.record()
            #if TSUZUKI_TRACE_SCREEN_PERMISSION
            NSLog("Tsuzuki screen permission: guide calls CGRequestScreenCaptureAccess")
            #endif
            #if TSUZUKI_TRACE_SCREEN_PERMISSION
            let granted = CGRequestScreenCaptureAccess()
            NSLog("Tsuzuki screen permission: guide request returned granted=%@", String(granted))
            #else
            _ = CGRequestScreenCaptureAccess()
            #endif
            return "null"
        case "set_consent":
            guard let value = Consent.value(fromArguments: argsJson) else {
                throw TsuzukiError.Failed(message: "set_consent needs value.")
            }
            Consent.record(value)
            return "null"
        default:
            throw TsuzukiError.Failed(message: "Unknown action \(name).")
        }
    }

    private func json(_ value: Any) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: value, options: .fragmentsAllowed),
              let text = String(data: data, encoding: .utf8) else { return "null" }
        return text
    }
}

/// The agent app has no Edit menu to dispatch Command-V. Forward it to the guide's focused editor.
private final class GuideWebView: WKWebView {
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
        if modifiers == .command, event.charactersIgnoringModifiers?.lowercased() == "v",
           window?.firstResponder?.tryToPerform(#selector(NSText.paste(_:)), with: self) == true {
            return true
        }
        return super.performKeyEquivalent(with: event)
    }
}

/// The user content controller keeps its handlers alive; this keeps the guide from being held
/// by the web view it owns.
private final class WeakScriptHandler: NSObject, WKScriptMessageHandler {
    private weak var target: WKScriptMessageHandler?
    init(_ target: WKScriptMessageHandler) { self.target = target }
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        target?.userContentController(controller, didReceive: message)
    }
}

/// Serves the page's files. It is made before the web view, which copies its configuration, and
/// then pointed at the guide.
private final class SchemeHandlerBox: NSObject, WKURLSchemeHandler {
    weak var target: WKURLSchemeHandler?
    func webView(_ webView: WKWebView, start urlSchemeTask: WKURLSchemeTask) {
        target?.webView(webView, start: urlSchemeTask)
    }
    func webView(_ webView: WKWebView, stop urlSchemeTask: WKURLSchemeTask) {}
}
