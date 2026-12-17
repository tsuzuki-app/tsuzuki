# Tsuzuki development guidelines

Tsuzuki is an open-source desktop app that uses language models to suggest useful continuations as you type. Suggestions can draw on context beyond the text immediately before the caret, including user-provided memory and screen context where enabled. Follow the context and privacy boundaries in [the architecture guide](docs/architecture.md).

## Implementation

- Keep completion policy and provider integration in the shared Rust core. Keep native editor access, screen capture, presentation, and credential storage in the platform shell. Windows and macOS (`platforms/macos`, Swift through UniFFI) are supported. Use the [release guide](docs/releasing.md) for publishing and verification; refer to GitHub Releases for the current release status.
- Prefer general editor integration and keep application-specific workarounds small. Support Japanese, English, Chinese, and other languages through shared behavior wherever possible.
- Use browser-based ChatGPT sign-in as the default connection method. Also support user-provided API keys for major model providers. Store credentials in OS-backed secure storage. Keep user settings in `config.toml` under `%APPDATA%\Tsuzuki` on Windows and `~/Library/Application Support/Tsuzuki` on macOS.
- Use [the architecture guide](docs/architecture.md) as the reference for component responsibilities and design constraints.

## Verification and pull requests

Follow the [contribution guide](CONTRIBUTING.md) for Windows build and verification commands, native editor checks, and pull request requirements. To check suggestions in real applications, follow [the GUI testing guide](docs/gui-testing.md).
