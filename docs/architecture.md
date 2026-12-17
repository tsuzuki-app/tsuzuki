# Tsuzuki architecture

**English** · [日本語](architecture.ja.md)

## Platform boundary

The shared Rust core owns the completion lifecycle. It decides when to collect context, send or cancel a request, and show a suggestion. It also owns request filtering, provider protocols, and authentication. This keeps completion behavior consistent across operating systems.

The shell supplies native capabilities through `PlatformHost`. It reads and edits the focused field, tracks input and caret changes, presents suggestions, captures the window and runs OCR locally, and uses the OS credential store. The Windows shell calls Rust directly. The macOS shell is written in Swift and calls the core through UniFFI. Both host the [shared onboarding UI](../ui/settings/) in a web view.

See the [core reference](../core/README.md) and [platform shell guide](porting.md) for the implementation contract.

## Language and privacy boundaries

The UI locale selects interface strings. The language detected in `MEMORY.md` determines how much of that file the core can use. These choices are independent.

The shell collects editor context and returns the window image together with local OCR text and coordinates when available. The core decides what can go into a request. It checks the text around the caret, any user-provided memory, and the image before sending them. If the core cannot safely redact detected sensitive content, it omits the affected memory or image, or cancels the request when the affected content is in the editor text. An image also needs usable local OCR to be sent. See [sensitive-information filtering](../core/README.md#sensitive-information-filtering).

## ChatGPT sign-in

Browser-based ChatGPT sign-in is the default. The shell opens the browser and provides OS-backed credential storage. The core manages OAuth and token refresh, keeps the access token in memory, and requires explicit consent and a valid sign-in for background completion. See the [ChatGPT implementation](../core/src/chatgpt.rs).

The ChatGPT access token goes only to fixed OpenAI API endpoints for completion and model discovery. Custom base URLs apply to the API-key modes. See [endpoint selection](../core/src/provider.rs).

## Verification

See the [contribution guide](../CONTRIBUTING.md#verify-your-change) for verification commands, the [testing procedure](gui-testing.md) for checks in real editors, and the [evaluation guide](../eval/README.md) for model evaluation.
