# Contributing to Tsuzuki

**English** · [日本語](CONTRIBUTING.ja.md)

Contributions to Tsuzuki are welcome. Use [GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues) to report bugs or suggest improvements. For a bug report, include your operating system and version, the affected application if relevant, steps to reproduce, and what you expected to happen.

## Prepare a change

Start from the `main` branch of [`tsuzuki-app/tsuzuki`](https://github.com/tsuzuki-app/tsuzuki). Create a topic branch, using a fork if you do not have write access to the repository.

See the [build instructions](README.md#build-from-source) for Windows and macOS prerequisites, the [architecture guide](docs/architecture.md) for component boundaries and privacy rules, and the [platform shell guide](docs/porting.md) if you change what the shells depend on or write a new one. Add unit or end-to-end tests for features and fixes where practical.

## Verify your change

For code changes, run these commands from the repository root on any operating system. CI runs the last three on Linux, so changes to the shared core and UI must pass there.

```sh
cargo build --release --workspace
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If you change native editor integration, verify the affected behavior in an application on that platform and record which application and interactions you checked, following [the GUI testing guide](docs/gui-testing.md). If you change the shared core or `ui/settings`, say in the pull request which platforms you could not check.

## Open a pull request

Push your topic branch and open a pull request with `tsuzuki-app/tsuzuki` as the base repository and `main` as the base branch. Describe what changed, why it changed, and how you verified it. Link any related issue and note any relevant checks you could not run.

Remove private text and credentials from logs, screenshots, and other files before sharing them in an issue or pull request.
