# Reusable GUI test launchers

Run these commands from a clean Tsuzuki checkout. On macOS, the launcher expects the official Tsuzuki repository as the origin. The first start builds a tagged test app and a local mock API for the checked-out commit. Later starts on the same commit reuse the cached build. A commit change needs one new build.

| Action | macOS (Bash) | Windows (PowerShell 7.4+) |
| --- | --- | --- |
| Start | `./tools/demo/gui-test.sh start` | `pwsh -NoProfile -File tools/demo/gui-test.ps1 start` |
| Status | `./tools/demo/gui-test.sh status` | `pwsh -NoProfile -File tools/demo/gui-test.ps1 status` |
| Stop | `./tools/demo/gui-test.sh stop` | `pwsh -NoProfile -File tools/demo/gui-test.ps1 stop` |

The launchers initialize isolated test settings, a loopback-only mock and a state log. Use only disposable test documents or unsent drafts. Do not enter an API key, sign in to a provider, or change the test connection settings. The launcher is not a system network sandbox.

- On macOS, the launcher uses a stable test app separate from the installed app. If the normal installed app was running, the launcher pauses it and restores it on stop. Confirm any macOS permission prompts manually for the test app.
- On Windows, quit the normal app before starting a test. The launcher refuses to start while another Tsuzuki process is running rather than stop it for you.
- Use the platform's tagged input helper as described in the [GUI testing guide](../../docs/gui-testing.md) ([日本語](../../docs/gui-testing.ja.md)). The test launcher does not add tagged input support to the production app.

Run `stop` when finished. Cache and log files live outside the checkout and must not be committed.
