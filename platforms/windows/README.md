# Tsuzuki on Windows

**English** · [日本語](README.ja.md) · [Tsuzuki](../../README.md)

The Windows shell implements `PlatformHost` for the [Rust core](../../core/README.md). It handles field capture, image capture and OCR, overlays, input events, and credential storage.

## Build the installer

Use Inno Setup 6.5 or later and the Microsoft Edge WebView2 Evergreen Bootstrapper. If the Inno Setup `Languages` directory lacks `ChineseSimplified.isl` or `ChineseTraditional.isl`, add those files from the [Inno Setup translations](https://jrsoftware.org/inno-setup/translations). Run the following from the repository root:

```powershell
.\platforms\windows\installer\build.ps1 -InnoCompiler 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' -WebViewBootstrapper 'C:\Downloads\MicrosoftEdgeWebview2Setup.exe'
```

The x64 installer and SHA-256 checksum go to `target/installer/` by default. For a signed build, pass the Inno Setup signing command through `-SignCommand`, including the timestamp options and the `$f` placeholder. Inno Setup then signs `tsuzuki.exe` before packaging it, as well as the uninstaller and Setup. The release workflow uses [`esigner-sign.ps1`](installer/esigner-sign.ps1) for SSL.com eSigner.

Setup runs with standard privileges. Consent to share information with the AI service is asked in the first-run guide, not in the installer. WebView2 installation needs internet access when the runtime is missing. Uninstalling preserves user settings, memory, and credentials. See the [installer sources](installer/).

## Configuration and storage

| Location | Contents |
| --- | --- |
| `%APPDATA%\Tsuzuki` | `config.toml` and `MEMORY.md` |
| `%LOCALAPPDATA%\Tsuzuki\webview2` | WebView2 profile |
| `%LOCALAPPDATA%\Tsuzuki\logs` | Request logs saved by older versions, deleted at startup |
| Windows Credential Manager | API keys stored by HTTPS endpoint under `Tsuzuki:<endpoint URL>` |

See the [core configuration reference](../../core/README.md#configuration) for settings.

## Windows integration

- **Field capture.** The shell prefers UI Automation and reads supported Win32 edit controls through window messages when necessary. It can use the PowerPoint object model to read text from slides and notes. Capture runs off the UI thread with time limits.
- **Google Docs.** Compatibility is unverified for this release. Enabling screen reader and braille support under **Tools → Accessibility** may help with testing but is not a guarantee. For a first check, try an unsent Gmail draft in Chrome or Edge.
- **IME.** The shell suppresses completion while it detects an active composition. It uses UI Automation's `TextEditPattern` when available and uses IME mode and recent keystrokes where needed. Detection depends on the capabilities of the focused control.
- **Overlay and insertion.** The overlay uses a layered window that lets clicks through and leaves focus in the editor. Standard Edit and RichEdit controls use `EM_REPLACESEL`. Other controls use clipboard paste, with restoration for supported clipboard formats. For diagnostics, `TSUZUKI_INSERT_METHOD` accepts `auto`, `message`, `keys`, or `paste`.
- **Browser capture.** The shell skips fields and images when it detects Edge InPrivate or Chrome Incognito. In Chromium- and Firefox-based browsers it omits the image if it cannot identify a focused page region.

See [field capture](src/field.rs), [IME detection](src/ime_logic.rs), [insertion](src/insert.rs), and [image capture](src/window_image.rs).

## Diagnostics and tests

To diagnose an input field for a support request, hold Shift while right-clicking the Tsuzuki tray icon and choose **Diagnose text input (after 3 seconds)**. Within 3 seconds, switch to the affected app and focus the field. The report shows what Windows UI Automation found and why Tsuzuki may skip completion. It contains no typed text. Review it, then press Ctrl+C while the report is open if you want to share it.

| Option | Behavior |
| --- | --- |
| `--diagnose-input` | Reports field detection and the reasons for skipping it, without printing or sending field text. |
| `--log-to-console` | Reports completion lifecycle, timing, errors, and changes in field state. |
| `--log-content` | Includes request text after redaction and the returned suggestion. Console output can contain private text. |
| `--trace-native` | Traces Windows capture, input, and insertion paths. |
| `--overlay-demo` | Previews the overlay and notifications without contacting an AI service. |
| `--config-dir PATH`, `--data-dir PATH` | Override the configuration and local data directories for testing. |

Run `cargo test -p tsuzuki-windows` from the repository root. The pure logic tests also run outside Windows. For native tests of UI Automation, OCR, WebView2, and text insertion, use an interactive Windows session. Some tests skip themselves when the clipboard or a suitable IME is unavailable.

To compare the tray icon states, with and without the check that marks masked sensitive information, at real size and enlarged for 100% to 200% display scaling, run `cargo run -p tsuzuki-windows --example tray_icon_preview -- tray-icons.html` and open the page. It runs on any platform.
