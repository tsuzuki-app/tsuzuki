# Tsuzuki

**English** · [日本語](README.ja.md)

Tsuzuki is a free, open-source AI autocomplete app for Windows and macOS. When you pause while typing an email, message, or note, it suggests what to write next right at the cursor, in the app you’re already using. Press **Tab** to insert the suggestion or **Esc** to dismiss it.

- **Uses what’s on screen.** When you reply to an email, Tsuzuki can use the times and meeting length proposed in the original message to suggest a reply.
- **Adapts to the writer.** If your imported AI memory says you like exploring small shops, Tsuzuki can suggest asking for time to wander when you draft a travel prompt.

To try it, download the installer from GitHub Releases and connect an AI service during setup. Tsuzuki itself is free; AI usage costs depend on the service you choose.

[**Website and demos**](https://tsuzuki-app.github.io/) · [**Download from GitHub Releases**](https://github.com/tsuzuki-app/tsuzuki/releases)

## Choose the AI you want to use

- **I already have ChatGPT Plus or Pro.** Sign in with ChatGPT to use your existing plan allowance. ChatGPT Free isn’t supported.
- **I want to try it for free.** Use the free tier of Gemini or OpenRouter with an API key.
- **I know which AI service I want to use.** Connect to a service like Gemini, Claude, or OpenRouter with an API key. You can also connect to a compatible local LLM server, though local models haven’t been tested.

## What Tsuzuki sends

To generate a suggestion, Tsuzuki sends text around the cursor and any relevant writing context from your optional `MEMORY.md` to the AI service you configure. It may also send an image of the active window if it can capture and process it. This data goes directly to the configured service, not to Tsuzuki’s developers.

Tsuzuki checks for sensitive information on your device before sending. It can redact detected information or omit content, but the filter can miss things. You can pause suggestions when working with sensitive material.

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
