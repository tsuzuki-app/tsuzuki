# Tsuzuki

**English** · [日本語](README.ja.md)

Tsuzuki is an open-source text autocomplete app for Windows and macOS. It suggests what to write next at the cursor, in the app you’re already using. Press **Tab** to insert a suggestion or **Esc** to dismiss it.

[**Website and demos**](https://tsuzuki-app.github.io/) · [GitHub Releases](https://github.com/tsuzuki-app/tsuzuki/releases)

## What Tsuzuki sends

To generate a suggestion, Tsuzuki sends text around the cursor and any relevant writing context from your optional `MEMORY.md` to the AI service you configure. When window capture is enabled and available, it may also send an image of the active window. This data goes directly to the configured service, not to Tsuzuki’s developers.

Tsuzuki checks for sensitive information on your device before sending. It can redact detected information or omit content, but the filter can miss things. You can choose not to send window images or pause suggestions when working with sensitive material.

To inspect the implementation, start with the [data flow and privacy boundaries](docs/architecture.md) and the [core reference](core/README.md#sensitive-information-filtering). The completion logic is shared in [Rust](core/); [Windows](platforms/windows/) and [macOS](platforms/macos/) handle native text input and display.

## Verify a download

Get the file and its matching SHA-256 checksum from the same [GitHub release](https://github.com/tsuzuki-app/tsuzuki/releases). The checksum checks that the bytes match. When a build attestation is available, it also lets you check which repository, workflow, and source tag produced the file.

[Verification commands and release-tag build instructions](docs/releasing.md)

## Build from source

The [Windows build guide](platforms/windows/README.md) covers the app and installer. The [macOS build guide](platforms/macos/README.md#build-on-a-mac) covers local builds, permissions, and the DMG. To build the source for a specific release, use the [release-tag instructions](docs/releasing.md#build-from-the-release-tag).

## Contributing

Report bugs and suggest improvements in [GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues). For input or display issues, include your OS, the app and input method you were using, and steps to reproduce with sample text. Remove private text and credentials before sharing logs or screenshots.

See the [contribution guide](CONTRIBUTING.md) for tests and pull requests.

## License

[MIT](LICENSE)
