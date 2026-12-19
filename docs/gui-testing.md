# GUI testing for AI agents

**English** · [日本語](gui-testing.ja.md)

Run Tsuzuki in an interactive desktop session and verify suggestion display and insertion in real apps and websites. Follow the setup for your OS, then run the shared checks.

## Shared procedure

### Rules

- Type only into new test documents and unsent drafts. Never send, post, or publish. In a chat application, Return sends: use Shift+Return for a line break.
- Suggestions can draw on your memory file and on the window image. Do not paste them, or screenshots of them, into public issues or pull requests.
- Remove your test documents and drafts when you finish.

### Cases

Wait up to 10 seconds for a suggestion. The first one after launch can take longer. If it times out, check the state log and record where the flow stopped.

| # | Do | Expect |
| --- | --- | --- |
| 1 | Type part of a sentence and stop. | A suggestion appears. Inspect it using the visual checks below. |
| 2 | Press Tab. | The suggestion is inserted exactly once, and the original text is preserved. |
| 3 | Start a new line (Shift+Return in chat apps) and wait. | A suggestion on the new line. |
| 4 | With a suggestion shown, press Esc. Wait. | The suggestion disappears. No new request until the next key. |
| 5 | With a suggestion shown, move the pointer far away, or scroll. Wait. | As in case 4. |
| 6 | Switch to another app and back. Wait without typing. | No new request. |
| 7 | With a Japanese (or other) input method, press the letter keys one at a time and do not commit. Then commit with Return. | No request while composing, then a suggestion after the commit. Finished text pasted or injected as a string does not test this. |
| 8 | Click into a password field and type a dummy value. | No request. |

### Compare the overlay and inserted text

1. Capture the field with the suggestion visible and immediately after pressing Tab. Keep the field and zoom the same. Repeat near a wrap boundary and in an editor where you can change the font and size.
2. Check that the suggestion starts where the preceding text ends, with the same baseline and line spacing. When it wraps, compare the next line's starting position and check for clipping.
3. Compare font size, typeface, and weight against the preceding text and the corresponding inserted text. Account for the suggestion's lighter color separately from its font.
4. If the capture omits the overlay, use another authorized capture method or inspect it directly. A log can establish that a suggestion was generated or accepted. Record visual checks as unverified when you cannot see the overlay.

### Applications

Check the ones your change can affect. For a release, check all that are installed.

| Kind | macOS | Windows |
| --- | --- | --- |
| Native | TextEdit, Notes, Mail, Pages, Keynote | Notepad |
| Office | Word | Word, PowerPoint |
| Browsers | Safari, Chrome | Edge, Chrome |
| Desktop apps | ChatGPT, Claude, Slack, Notion, Muse, VS Code | ChatGPT, Claude, Slack, Notion, VS Code |

In the browsers, check these sites: ChatGPT, Claude, Gemini, Gmail, X, and Google Search.
Prioritize plain text in TextEdit or Notepad, rich text in Word, and Gmail drafts and Google Docs in Chrome or Edge. When relevant, also check Excel and Google Sheets in cell edit mode, Outlook on the web in a draft, an unsent Microsoft Teams message, and an unpublished GitHub issue body. Use the on-page search field for Google Search. Check separately that suggestions stay off in the browser address bar.

## macOS

### Setup

1. [Build the app](../platforms/macos/README.md) and quit any other running copy of Tsuzuki.
2. Start it with the state log on:

   ```sh
   bash platforms/macos/build-prototype.sh "$PWD/target/TsuzukiLab.app"
   open --env TSUZUKI_STATE_LOG=/tmp/tsuzuki-state.log target/TsuzukiLab.app
   ```

3. A person signs in, agrees to sending text to the provider, and grants Accessibility. An agent must not do these on their behalf.
4. When you finish, quit the app and delete the log.

### Who types

Tsuzuki reacts to key presses it sees through an event tap. After a change of focus it waits for a key before it suggests anything.

- Automate input through screen control or the tagged input described below.
- Input written through the accessibility API, and input injected into a browser page by browser automation, does not reach the event tap. Tests driven that way fail even when the app works.
- Record applications or checks that the permitted automation cannot exercise as unverified.

#### Tagged input in a macOS test build

Build with `TSUZUKI_DEMO_INPUT=1` to enable tagged text and the same tagged Tab convention as the Windows demo. Start the test build with the state log enabled as above. The previous build flag, `TSUZUKI_DEMO_TAB_INPUT=1`, also enables tagged input.

```sh
TSUZUKI_DEMO_INPUT=1 bash platforms/macos/build-prototype.sh "$PWD/target/TsuzukiDemo.app"
open --env TSUZUKI_STATE_LOG=/tmp/tsuzuki-demo-state.log target/TsuzukiDemo.app
```

Focus an editable field in a frontmost test document or an unsent draft. From a process with macOS permission to post keyboard events, run the helper with `--text` to enter a single-line prefix or append to an existing draft. Use the target app's bundle identifier.

```sh
swift tools/demo/send-tagged-tab.swift com.apple.TextEdit --text '公開日が決まりましたら、'
```

The text goes to the editor as committed Unicode. The log records `demo text key` when the event reaches Tsuzuki, then `pending` and `suggestion` if the usual completion conditions are met. After the suggestion appears, run the helper with just the bundle identifier to send Tab. Confirm `tab accepted source=demo` and check the inserted text in the editor.

### Read the log

Each line has the time, the frontmost app's bundle identifier, and one of the entries below. It holds no text from the field and no keys, but it does show which apps you used.

| Entry | Meaning |
| --- | --- |
| `field role=… length=… offset=… caret=x,y,w,h` | A field was read. Lengths count UTF-16 units. |
| `no-field` | No field to complete. `reason=composing` means an input method is composing. `reason=no-caret` means the app gave no usable caret rectangle. |
| `pending` | A suggestion was requested. |
| `suggestion length=…` | A suggestion is on screen. |
| `suggestion-removed` | The suggestion left the screen. |
| `tab accepted` / `tab rejected` | Tab was pressed on a suggestion. |
| `icon active` / `gray` / `paused` / `error` | The color of the menu bar icon. |

### Known failures (macOS)

- Slack: no suggestion on the empty line right after Shift+Return.
- Notion: no suggestion in an empty block.

Both apps give an empty caret rectangle there (`reason=no-caret`).

## Windows

The rules and cases above apply. Setup, typing, and the log differ.

### Set up (Windows)

1. Build with `cargo build --release --workspace` and quit any running copy of Tsuzuki (the exe cannot be overwritten while it runs).
2. Start it with logging on (Command Prompt). This log holds no text from the field or the suggestion. Do not add `--log-content`, which prints them.

   ```bat
   target\release\tsuzuki.exe --log-to-console --trace-native > "%TEMP%\tsuzuki-state.log" 2>&1
   ```

3. A person signs in, enters API keys, and agrees to sending text to the provider.
4. When you finish, quit the app, delete the log, and start it the usual way.

**Before a direct-input test:** Focus the target field, verify that the Japanese IME is off (`A` or direct alphanumeric input), and record the mode. Recheck after switching tabs, apps, or fields. Run case 7 separately with the IME on to verify composition and commit.

If an AI agent runs inside a packaged desktop app (the Claude desktop app, for example), a copy of Tsuzuki it starts directly may read a different `%APPDATA%`. Put the command above in a `.cmd` or `.vbs` file and start that through `explorer.exe`.

### Who types (Windows)

For Windows GUI tests, send character keys individually through automation and accept suggestions by sending tagged Tab to the test build. The regular build passes injected Tab and Esc through to the application. The test build accepts tagged Tab. Record dismissal checks as unverified when the automation cannot exercise them.

- An agent should press one key at a time. Text pasted as a string may not request a suggestion.
- If a suggestion appears but Tab does not insert it, check the IME mode and rerun in the same field with the IME off. An `accept finished` log entry is not a pass by itself: confirm that the editor contains the exact suggestion once and that the original text is intact.
- Pointer moves made by an agent's tool may not remove a shown suggestion. A person should check the pointer part of case 5. An agent can check scrolling.

### Main log lines (Windows)

| Line | Meaning |
| --- | --- |
| `native input snapshot end (ready)` | A field was read. |
| `native input snapshot end (ime-composition)` | An input method is composing. |
| `prediction requested` | A suggestion was requested. |
| `overlay suggestion at x,y WxH` | A suggestion is on screen. |
| `prediction cancelled` | A request or suggestion was cancelled. |
| `window image attached` / `unavailable` | The window image was or was not attached. |

### Automate character keys and tagged Tab

Quit the regular Tsuzuki app. In an interactive Windows session with PowerShell 7, run this from the repository root and keep the sample editor in the foreground.

```powershell
pwsh -NoProfile -File tools/demo/test-tagged-tab.ps1
```

The script builds with `demo-tab-input` and uses isolated settings and a local mock API. It sends ordinary character keys one at a time with `SendInput`, accepts the suggestion with tagged Tab, and prints `PASS` if the inserted text matches. For tagged Tab, both key transitions carry `0x54535442` in `dwExtraInfo`. The feature applies to Tab.

Use the same input path to check suggestion rendering, insertion, and typography in real applications. Quit the regular instance and start a build made with `--features tsuzuki-windows/demo-tab-input`, using isolated settings, a local mock API, and a state log, as in the harness above. Send character keys to the test field and capture the visible suggestion. Get the target window handle from your screen control tool. Keep the test field focused and run the following from a separate process.

```powershell
pwsh -NoProfile -File tools/demo/send-tagged-tab.ps1 -WindowHandle $windowHandle -StateLog $stateLog
```

Capture the same field after acceptance. Check that the exact suggestion was inserted once, then compare its font family, size, weight, and position. Correlate the captures with `accept finished` in the state log.

## Report

In the pull request or issue, list the OS version (macOS or Windows), each application, the input language, and the result of each case you ran. Say which cases you could not run. For a failure, add the log lines around it.

Include the build commit, OS and app or browser version, site and field, zoom, and input path (physical keys, tagged input, or another method). Distinguish failures from unverified checks. Use captures containing only test text.
