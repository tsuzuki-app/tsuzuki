# Tsuzuki core

**English** · [日本語](README.ja.md) · [Tsuzuki](../README.md)

The Rust core owns the completion lifecycle, configuration, request filtering, and provider protocols. A platform implements `PlatformHost` to read and edit the focused field, capture images and run OCR, present suggestions and notices, and store credentials. See the [architecture notes](../docs/architecture.md).

## Engine and host contract

- `activity()` hides the current suggestion, cancels any pending request, and restarts the idle timer (1,000 ms by default). The engine keeps at most one completion task and reads the field again before sending. It skips blank fields, active selections, and fields with non-whitespace text after the cursor on the same line.
- The engine calls `show_pending()` before sending a request and then calls `show_suggestion()` or `hide()` as appropriate. Display callbacks run while the engine state is locked. They must avoid calling back into `Engine` synchronously.
- `notify()` distinguishes rate limits, exhausted credits or quota, and other request failures. Repeated notices of the same rate-limit or quota condition are throttled to once per minute.

## Configuration

Settings in `config.toml` take precedence over defaults. Environment variables are not read, so variables set for other tools, such as `ANTHROPIC_BASE_URL`, do not change the connection. The parser rejects unknown keys and replaces the file only after writing the new configuration to a temporary file.

| Setting | Purpose |
| --- | --- |
| `provider` | Selects `chatgpt` (default), `openai`, or `anthropic`. |
| `[openai]`, `[anthropic]` | Each accepts `base_url` and `model`. |
| `request_options` | Provider request options as a JSON string. |
| `[options]` | Includes `paused`. |
| `system_prompt`, `welcomed` | Override the built-in prediction prompt and record completion of onboarding, respectively. |

Legacy `save_requests` and `send_window_image` settings are ignored. The core deletes request log directories named in the `YYYYMMDD_HHMMSS_NNN` format, saved by older versions, on startup.

## Provider requests and responses

| API-key mode | Default base URL | Completion path | Authentication |
| --- | --- | --- | --- |
| `openai` | `https://api.openai.com/v1` | `/chat/completions` | `Authorization: Bearer` |
| `anthropic` | `https://api.anthropic.com/v1` | `/messages` | `x-api-key`, with a separate `anthropic-version` header |

For API-key modes, HTTPS requires a credential. Unauthenticated HTTP is allowed for loopback and eligible private-network addresses, including private or link-local IPs and local names recognized by the transport policy. The HTTP client uses the OS trust store, rejects redirects, and applies a 60-second timeout. ChatGPT uses a separate OAuth transport. See [the HTTP client](src/http.rs) and [ChatGPT authentication](src/chatgpt.rs).

The request puts the system instructions and available memory before the changing input: the window image, then timezone-aware `local_datetime`, `after_cursor`, and finally `before_cursor`, so that the text the suggestion continues comes last. Anthropic marks the end of the stable prefix for prompt caching. Application names, window titles, and field labels are excluded. See [request assembly](src/request.rs) and the [prediction prompt](prediction-prompt.txt).

[Model defaults](models.toml) are embedded at build time. The first matching model rule adds options to the provider defaults. Rules match a prefix or a model family. `list_models()` fetches model choices asynchronously using the provider-specific endpoint.

For OpenAI-format responses, the parser reads the first choice. For Anthropic, it joins the text blocks. For ChatGPT, it collects text from the Responses API stream. When a model hits its output limit, the parser reports that condition and can still use the text it received. It selects the first usable line and can preserve one leading space to separate the continuation from the preceding text. The prompt guides the length of the suggestion. See [response parsing](src/response.rs).

## Sensitive information filtering

- The text filter matches against Unicode NFKC-normalized text and maps matches back to the original spans. It detects patterns such as credential markers, some token formats, email addresses, long digit sequences, and runs of BIP39 words. Localized keyword and word lists live in [locales/](locales/).
- The request builder replaces safe-to-identify spans with `[redacted]` and also checks for matches across the cursor boundary. It drops memory that cannot be safely redacted and cancels completion when the field text cannot be safely redacted.
- Memory is read from the start of the file, with truncation at a complete line when needed. The limits are 4,000 UTF-16 code units for Latin-script languages, 2,000 for Japanese and Chinese, and 2,500 for Korean. See [language rules](src/lang.rs).
- Image filtering uses the host's OCR words and bounding boxes. It masks matched lines with a four-pixel margin and may mask all recognized lines for ambiguous or cross-line matches. Missing OCR or geometry that prevents safe masking causes the image to be omitted.

Language registration and UTF-16 limits live in [src/lang.rs](src/lang.rs). Locale data lives in [locales/](locales/).

Run the core tests from the repository root with `cargo test -p tsuzuki-core`.
