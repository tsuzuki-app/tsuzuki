# Build and verify a Tsuzuki release

[日本語](releasing.ja.md)

## Build from the release tag

Check out the tag you want to build. Install [rustup](https://rustup.rs/) so Cargo uses the Rust version in `rust-toolchain.toml`. Cargo uses the checked-in `Cargo.lock` for Windows and macOS.

### Windows x64

Install the Visual Studio C++ build tools with the Windows SDK and Inno Setup 6.7.1. Use a Microsoft-signed WebView2 Evergreen Bootstrapper matching the SHA-256 configured for the release. Copy [ChineseSimplified.isl and ChineseTraditional.isl from the Inno Setup 6.7.1 source](https://github.com/jrsoftware/issrc/tree/is-6_7_1/Files/Languages/Unofficial) into your Inno Setup installation’s `Languages` directory. From the repository root in PowerShell:

```powershell
rustup target add x86_64-pc-windows-msvc
.\platforms\windows\installer\build.ps1 -InnoCompiler 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' -WebViewBootstrapper 'C:\Downloads\MicrosoftEdgeWebview2Setup.exe'
```

The standalone executable is `target/x86_64-pc-windows-msvc/release/tsuzuki.exe`. It requires a WebView2 Runtime already installed on the system. The installer and its checksum are in `target/installer/`. See the [Windows guide](../platforms/windows/README.md) for the manual signing option.

### macOS (Apple silicon)

Install Xcode 26.2 and select it for this build. From the repository root:

```bash
version=0.1.3 # Replace with the checked-out tag, without v.
export DEVELOPER_DIR=/Applications/Xcode_26.2.app/Contents/Developer
export MACOSX_DEPLOYMENT_TARGET=13.0
export TSUZUKI_CODESIGN_IDENTITY=-
TSUZUKI_HEADLESS_DMG=1 bash platforms/macos/scripts/make-dmg.sh "$PWD/target/Tsuzuki-$version-macos.dmg"
ditto -c -k --keepParent target/TsuzukiLab.app "target/Tsuzuki-$version-macos-arm64.zip"
```

The ZIP preserves the executable inside the signed `.app` bundle. The DMG contains the app and a shortcut to Applications. The local commands above use ad-hoc signing. GitHub Actions signs and notarizes both macOS distribution files. Screen capture requires macOS 14 or later. See the [macOS guide](../platforms/macos/README.md) for the manual Finder layout and Developer ID signing and notarization.

## Verify downloads from GitHub Releases

Download the asset and its matching `.sha256` sidecar from the same [Tsuzuki release](https://github.com/tsuzuki-app/tsuzuki/releases). Run the commands from the download directory and replace the example version with the downloaded tag. The website's download buttons serve `Tsuzuki-Setup-x64.exe` and `Tsuzuki-macos.dmg`, copies of that release's versioned installers with their own sidecars. Verify them the same way. Their build attestation is the versioned file's, because the bytes are identical.

On Windows:

```powershell
$file = 'Tsuzuki-Setup-0.1.3-x64.exe' # Or Tsuzuki-Setup-x64.exe, Tsuzuki-0.1.3-windows-x64.exe
$expected = (Get-Content -LiteralPath "$file.sha256" -Raw).Trim()
$actual = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
if ("$actual  $file" -cne $expected) { throw 'SHA-256 mismatch' }
```

On macOS:

```bash
file=Tsuzuki-0.1.3-macos.dmg # Or Tsuzuki-macos.dmg, Tsuzuki-0.1.3-macos-arm64.zip
shasum -a 256 -c "$file.sha256"
```

For releases with a published build attestation, verify build provenance with a current [GitHub CLI](https://cli.github.com/manual/gh_attestation_verify). Sign in with `gh auth login` using an account with repository access. `$file` is the asset selected above in either shell.

```sh
gh attestation verify "$file" -R tsuzuki-app/tsuzuki --signer-workflow tsuzuki-app/tsuzuki/.github/workflows/release.yml --source-ref refs/tags/v0.1.3 --deny-self-hosted-runners
```

Check the SHA-256 and verify the build attestation when one is available. SHA-256 checks the downloaded bytes against the sidecar. Attestation ties those bytes to the repository, workflow and source tag. Releases created before this workflow have only the verification information originally provided with them.

## Publish a release

- The workflow generates [GitHub build attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations) for public repositories. Private repositories on GitHub Free use checksums and the macOS signature and notarization ticket.
- Under **Settings → Secrets and variables → Actions**, add the repository variable `MACOS_TEAM_ID` and four repository secrets. Set `MACOS_CERTIFICATE_BASE64` to the Base64-encoded password-protected Developer ID Application `.p12` (certificate and private key), `MACOS_CERTIFICATE_PASSWORD` to its export password, `MACOS_NOTARY_APPLE_ID` to your Apple Account email, and `MACOS_NOTARY_PASSWORD` to an Apple app-specific password for CI.
- To sign the Windows files with SSL.com eSigner, add the repository secrets `ES_USERNAME` and `ES_PASSWORD` (the SSL.com account), `ES_TOTP_SECRET` (the secret code shown with the eSigner QR code) and, when the account has more than one eSigner certificate, `CREDENTIAL_ID`. Inno Setup then signs `tsuzuki.exe` before packaging it, the uninstaller and Setup through [`esigner-sign.ps1`](../platforms/windows/installer/esigner-sign.ps1), which runs SSL.com CodeSignTool and checks each timestamped signature. Without these secrets the Windows files are built unsigned with a warning. To try signing without publishing, run the Release workflow from the Actions tab on `main`: a manual run builds only the Windows files and keeps them as the `windows-release` artifact. Each release uses about three eSigner signings.
- Under **Settings → Secrets and variables → Actions → Variables**, set `WEBVIEW2_BOOTSTRAPPER_URL` to the HTTPS URL of a reviewed Microsoft Evergreen Bootstrapper and `WEBVIEW2_BOOTSTRAPPER_SHA256` to the 64-digit SHA-256 of that exact file. After obtaining the bootstrapper from [Microsoft](https://developer.microsoft.com/microsoft-edge/webview2/#download-section), check its Microsoft Authenticode signature and record the hash. Use the resolved download URL or a stable HTTPS copy of the reviewed file. Update URL and hash together when rotating it. The workflow checks the hash, and the installer script checks the signature. Windows can still install the current Evergreen Runtime when the user runs Setup.
- Update the version in `platforms/windows/Cargo.toml` and refresh and commit the corresponding `Cargo.lock` entry. Once the workflow and version update are on the release commit in `tsuzuki-app/tsuzuki`, tag that commit. Check that `git remote get-url origin` points to `tsuzuki-app/tsuzuki`, not the private development repository, before pushing the tag. For example, `git tag -a v0.1.3 -m v0.1.3` then `git push origin refs/tags/v0.1.3`.
- The workflow uploads both platforms' assets and checksum sidecars to a draft before publishing it as the latest release. A retry can replace generated assets in an incomplete draft. Published releases are protected from replacement by this workflow.
- Each release also carries `Tsuzuki-Setup-x64.exe` and `Tsuzuki-macos.dmg`, so these URLs always download the newest installers and the website needs no change per release: `https://github.com/tsuzuki-app/tsuzuki/releases/latest/download/Tsuzuki-Setup-x64.exe` and `https://github.com/tsuzuki-app/tsuzuki/releases/latest/download/Tsuzuki-macos.dmg`. GitHub's latest release skips drafts and pre-releases, and the URLs work without signing in only while the repository is public.

## Verify the public download path before announcing

1. In a signed-out browser session, open the [Tsuzuki website](https://tsuzuki-app.github.io/) and download both installers via the site buttons. Confirm that each download comes from the intended GitHub release tag, not an older release.
2. From that release, get the matching `.sha256` sidecar for each downloaded file. Run the [download verification commands](#verify-downloads-from-github-releases) on those exact files, including the build attestation when available. The attestation check can use an authenticated GitHub CLI session; it does not replace the signed-out download check.
3. Install and launch those files on the corresponding OS, preferably on a machine without a prior Tsuzuki install. For the notarized Mac release, confirm that it opens without a Gatekeeper override. Record the release tag and checks that passed before announcing.
