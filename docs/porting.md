# Writing a platform shell

**English** · [日本語](porting.ja.md)

This guide describes what any operating-system shell has to provide for Tsuzuki and what it can rely on the shared code for. It states the contract between the two. It does not choose technologies for a platform: which accessibility API, window toolkit, or secret store a shell uses is up to the people who write it. For the reasoning behind the split, see the [architecture guide](architecture.md).

## What is shared and what is not

| Shared (do not reimplement) | Per platform (the shell) |
| --- | --- |
| When to read the field, wait, request, cancel, and show a result: the `Engine` in [core](../core/README.md) | Finding the focused field and reading the text around the caret |
| Provider protocols, ChatGPT sign-in, model lists, request building | Locating the caret on screen and drawing the pending dots and the suggestion |
| Sensitive-information filtering, language rules, memory limits | Putting the accepted text into the field |
| Settings in `config.toml`, `MEMORY.md`, and the settings backend | Watching input events (key presses, caret and focus changes) |
| The first-run guide ([ui/settings](../ui/settings/)), in eight languages | Capturing the window image and running local OCR |
| Tray status and text (`status` module) | A window that hosts the web pages, the tray or menu bar item, and notifications |
| | Secret storage, start at sign-in, opening links |

Keep policy in the core. If a decision does not depend on the operating system, such as whether a field qualifies for completion or how a response is trimmed, put it in the core so that every shell benefits and every shell is tested against it. A shell should only hold decisions that exist because of how its operating system reports things.

## The completion contract: `PlatformHost`

A shell creates an `Engine` with `Engine::new(paths, host)`, where `host` implements [`PlatformHost`](../core/src/host.rs). The shell then reports what it observes and answers the engine's calls.

**The shell calls the engine:**

- `activity(kind)` for each `ActivityKind` it observes: `Input`, `CaretMoved`, `FocusChanged`, `TitleChanged`. Each call cancels the current attempt and starts the idle wait again.
- `accept()` when the user takes the suggestion, and `dismiss()` when the user declines it. `accept()` inserts through `PlatformHost::insert`.

**The engine calls the shell** (from its own worker threads, never from the shell's UI thread):

| Method | What the shell does |
| --- | --- |
| `capture(want_image)` | Read the focused field. Return `None` when there is no usable field. `before` is up to 4,000 UTF-16 code units before the caret and `after` is up to 2,000 after it. Set `has_selection`, the caret rectangle in physical screen pixels, and the text direction. With `want_image`, add a capture of the window with the local OCR result. |
| `capture_preflight`, `capture_after_idle`, `capture_is_current` | Optional. Use them when reading is cheap before the idle wait and expensive after, or when the shell can tell that focus has moved to another context. The defaults call `capture`. |
| `insert(insertion)` | Put the text at the caret of the field that was captured. Report `Failed` rather than guessing when the field has changed. |
| `show_pending`, `show_suggestion`, `hide` | Draw, update, and remove the indicator and the suggestion at the caret. |
| `prediction_checking`, `prediction_scheduled`, `prediction_skipped` | Optional status hooks, used for the tray icon. |
| `notify(notice)` | Tell the user about rate limits, missing keys, and filter actions. A `Notice` never contains the sensitive text. |
| `secret_get`, `secret_set`, `secret_delete` | Store credentials in the operating system's secret store. |

Rules that are easy to miss:

- The display methods run while the engine holds its state lock. Do not call back into the `Engine` from inside them; post the work to another thread.
- The core never sends a window image unless OCR ran locally and produced words with bounding boxes. Without OCR, return the snapshot without an image. Do not send the image anywhere yourself.
- Never write the captured text, the image, or the memory to a log, a temporary file, or a crash report.
- The caret height is the line height. For an empty field, give a positive height only when you can locate the caret and have found no evidence of a placeholder; otherwise the core waits for text.

## The settings window

The shared pages in [ui/settings](../ui/settings/) are plain HTML and JavaScript. A shell shows them in a web view and connects the web view to the core's settings backend.

1. Serve the files from `tsuzuki_core::settings_page::assets::asset(path)` (the pages are built into the program), and use `is_own_address(url)` to keep the web view from navigating elsewhere.
2. Deliver `window.ipc.postMessage(text)` calls from the page to `ipc::handle` (or `handle_with` for answers that come later) and return the reply through `window.tsuzukiReply(reply)`. The messages are `{"id", "cmd", "args"}` and the replies are `{"id", "ok", "value"}` or `{"id", "ok": false, "error"}`. Messages can contain an API key, so never log them.
3. Implement [`Shell`](../core/src/settings_page/backend.rs) and hand it to a `PageBackend` together with the engine, `AppPaths`, and the language. `Shell` covers what only the operating system can do: the secret store, start at sign-in, opening links (for the browser sign-in), and closing the window. Optional hooks tell the shell that a setting changed or that the ChatGPT sign-in was verified.
4. Something that only one platform has, such as a permission the user must grant, goes through `platform_state()` and `platform_action()`. The page asks the shell by name, and the pages in `ui/settings` show the matching controls only when the platform reports itself. Shared pages must keep working without these hooks.

A new platform must not need changes to the shared pages for things the pages already do. If it needs a platform-specific text or control, add it as a platform variant in the page (see how `common.js` resolves a `Mac` suffix) and keep the other platforms unchanged.

## Files and settings

`AppPaths` holds the per-user folders. `config.toml` and `MEMORY.md` live in the configuration folder (`%APPDATA%\Tsuzuki` on Windows and `~/Library/Application Support/Tsuzuki` on macOS). The core parses `config.toml` strictly and replaces it only after writing a temporary file, so a shell should read and change settings through the engine instead of editing the file. Environment variables are not read.

## Status in the tray or menu bar

The `status` module in the core turns engine events into the state that a tray icon and tooltip show, including the texts (`TrayTexts`) and the colors of the dots. A shell draws what it gets, so the states mean the same on every platform.

## Existing shells

Read these for working examples. They are not templates to copy: each reflects its operating system.

| Concern | Windows ([platforms/windows](../platforms/windows/)) | macOS ([platforms/macos](../platforms/macos/)) |
| --- | --- | --- |
| Reading the field and the caret | `field.rs`, with the decisions in `field_logic.rs` | `main.swift`, with the decisions in `Logic/ShellLogic.swift` |
| Input events | `input.rs`, `input_logic.rs`, `ime_logic.rs` | `main.swift` |
| Insertion | `insert.rs`, `insert_logic.rs` | `main.swift`, `insertText` in `Logic/ShellLogic.swift` |
| Overlay | `overlay.rs`, `render.rs` | `main.swift`, `PendingDots.swift` |
| Window image and OCR | `window_image.rs`, `capture_worker.rs` | `WindowCapture.swift`, `Logic/TextRecognition.swift` |
| Secrets | `secrets.rs` | Keychain |
| Settings window | `settings_window.rs`, `settings_shell.rs` | `GuideWindow.swift`, `ffi/src/lib.rs` |
| Connection to the core | Direct Rust calls | UniFFI ([platforms/macos/ffi](../platforms/macos/ffi/)) |

## Verification

- Run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` before you open a pull request. CI runs them on Linux for every push to `main` that changes more than documentation, so a change to the core or to `ui/settings` must pass without any platform's native libraries.
- The core's tests use a fake `PlatformHost`. A new shell can use the same approach for its own decision logic: keep the decisions that do not call the operating system in modules that build and test on every platform, as the Windows shell does with its `*_logic.rs` files.
- Native behavior needs a real machine. Check the application types that matter for your platform, write down which ones you tried and what you did in them, and say so in the pull request.
- If you change something shared, say which platforms you could not check. Another contributor can then check them.
