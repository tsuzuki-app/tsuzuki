# Tsuzuki のリリースをビルド・検証する

[English](releasing.md)

## ソースからビルドする

対象のリリースタグをチェックアウトし、[rustup](https://rustup.rs/) をインストールしてください。Rust のバージョンは `rust-toolchain.toml`、Windows・macOS の Cargo 依存関係は `Cargo.lock` で固定しています。

### Windows x64

Windows SDK を含む Visual Studio C++ Build Tools と Inno Setup 6.7.1 を用意します。Microsoft 署名付きの WebView2 Evergreen Bootstrapper は、リリース用に設定した SHA-256 と一致するものを使います。 Inno Setup 6.7.1 のソースにある [ChineseSimplified.isl と ChineseTraditional.isl](https://github.com/jrsoftware/issrc/tree/is-6_7_1/Files/Languages/Unofficial) を、Inno Setup のインストール先の `Languages` フォルダーに入れてください。リポジトリのルートで PowerShell から実行します。

```powershell
rustup target add x86_64-pc-windows-msvc
.\platforms\windows\installer\build.ps1 -InnoCompiler 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' -WebViewBootstrapper 'C:\Downloads\MicrosoftEdgeWebview2Setup.exe'
```

単体の実行ファイルは `target/x86_64-pc-windows-msvc/release/tsuzuki.exe` に生成されます。起動するには WebView2 Runtime が必要です。インストーラーとチェックサムは `target/installer/` に生成されます。手動で署名する場合は [Windows 版ガイド](../platforms/windows/README.ja.md) を参照してください。

### macOS（Apple Silicon）

Xcode 26.2 をインストールします。リポジトリのルートで実行します。

```bash
version=0.1.3 # チェックアウトしたタグから v を除いた値
export DEVELOPER_DIR=/Applications/Xcode_26.2.app/Contents/Developer
export MACOSX_DEPLOYMENT_TARGET=13.0
export TSUZUKI_CODESIGN_IDENTITY=-
TSUZUKI_HEADLESS_DMG=1 bash platforms/macos/scripts/make-dmg.sh "$PWD/target/Tsuzuki-$version-macos.dmg"
ditto -c -k --keepParent target/TsuzukiLab.app "target/Tsuzuki-$version-macos-arm64.zip"
```

ZIP には実行ファイルを含む署名済みのアプリバンドルが入ります。DMG にはアプリと「アプリケーション」へのリンクが入ります。上のローカル手順は ad-hoc 署名を使います。GitHub Actions は macOS の両方の配布ファイルに署名し、公証を取得します。画面キャプチャには macOS 14 以降が必要です。Finder でのレイアウトや Developer ID 署名と公証の手順は [macOS 版ガイド](../platforms/macos/README.ja.md) を参照してください。

## ダウンロードしたファイルを検証する

[GitHub Releases](https://github.com/tsuzuki-app/tsuzuki/releases) の同じリリースから、配布ファイルと対応する `.sha256` ファイルをダウンロードします。ダウンロード先のディレクトリで実行し、例のバージョンはダウンロードしたタグに合わせてください。ウェブサイトのダウンロードボタンが配布する `Tsuzuki-Setup-x64.exe` と `Tsuzuki-macos.dmg` は、同じリリースのバージョン付きインストーラーの複製で、それぞれ `.sha256` ファイルがあります。同じ手順で検証してください。内容が同一なので、来歴証明はバージョン付きのファイルのものがそのまま使えます。

Windows の PowerShell で実行します。

```powershell
$file = 'Tsuzuki-Setup-0.1.3-x64.exe' # または Tsuzuki-Setup-x64.exe、Tsuzuki-0.1.3-windows-x64.exe
$expected = (Get-Content -LiteralPath "$file.sha256" -Raw).Trim()
$actual = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
if ("$actual  $file" -cne $expected) { throw 'SHA-256 が一致しません' }
```

macOS のターミナルで実行します。

```bash
file=Tsuzuki-0.1.3-macos.dmg # または Tsuzuki-macos.dmg、Tsuzuki-0.1.3-macos-arm64.zip
shasum -a 256 -c "$file.sha256"
```

ビルド来歴証明が公開されているリリースでは、最新版の [GitHub CLI](https://cli.github.com/manual/gh_attestation_verify) でビルド来歴を検証します。リポジトリへのアクセス権があるアカウントで `gh auth login` を実行してください。`$file` は上で選んだ配布ファイルです。

```sh
gh attestation verify "$file" -R tsuzuki-app/tsuzuki --signer-workflow tsuzuki-app/tsuzuki/.github/workflows/release.yml --source-ref refs/tags/v0.1.3 --deny-self-hosted-runners
```

SHA-256 を検証し、来歴証明がある場合はそれも検証してください。SHA-256 はダウンロードした内容がチェックサムと一致することを確認します。来歴証明は、そのファイルをリポジトリ・ワークフロー・ソースタグと結びつけます。自動化以前のリリースは、当時公開された検証情報を参照してください。

## リリースを公開する

- 公開リポジトリでは [GitHub のビルド来歴証明](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations) を生成します。GitHub Free の非公開リポジトリでは、チェックサムと macOS の署名・公証チケットを使用します。
- **Settings → Secrets and variables → Actions** で、リポジトリ変数 `MACOS_TEAM_ID` と4件のリポジトリ Secrets を設定します。`MACOS_CERTIFICATE_BASE64` は Developer ID Application 証明書と秘密鍵を含むパスワード付き `.p12` を Base64 化した値、`MACOS_CERTIFICATE_PASSWORD` は書き出し時のパスワード、`MACOS_NOTARY_APPLE_ID` は Apple Account のメールアドレス、`MACOS_NOTARY_PASSWORD` は CI 用に発行した Apple のアプリ用パスワードです。
- Windows の配布ファイルに SSL.com eSigner で署名するには、リポジトリ Secrets に `ES_USERNAME` と `ES_PASSWORD`（SSL.com のアカウント）、`ES_TOTP_SECRET`（eSigner の QR コードと一緒に表示される秘密コード）を設定します。アカウントに eSigner の証明書が複数ある場合は `CREDENTIAL_ID` も設定します。Inno Setup が [`esigner-sign.ps1`](../platforms/windows/installer/esigner-sign.ps1) を通じて SSL.com CodeSignTool を実行し、同梱前の `tsuzuki.exe`、アンインストーラー、セットアップに署名して、タイムスタンプ付きの署名を確認します。これらの Secrets がない場合は、警告を出して署名なしでビルドします。公開せずに署名を試すには、Actions タブから `main` で Release ワークフローを手動実行します。手動実行では Windows の配布ファイルだけをビルドし、`windows-release` アーティファクトとして残します。1回のリリースで eSigner の署名を約3回使います。
- リポジトリの **Settings → Secrets and variables → Actions → Variables** で、`WEBVIEW2_BOOTSTRAPPER_URL` に確認済みブートストラッパーの HTTPS URL、`WEBVIEW2_BOOTSTRAPPER_SHA256` にそのファイルの 64 桁の SHA-256 を設定します。[Microsoft](https://developer.microsoft.com/microsoft-edge/webview2/#download-section) から取得し、Microsoft の Authenticode 署名を確認してからハッシュを記録します。リダイレクト先のダウンロード URL または確認済みファイルを固定した HTTPS URL を使用し、更新時は URL とハッシュを同時に変更してください。ビルド時にハッシュ、インストーラー生成時に署名を確認します。利用者がセットアップを実行した際には、従来どおり最新の Evergreen Runtime をインストールできます。
- `platforms/windows/Cargo.toml` のバージョンを更新し、対応する `Cargo.lock` の更新もコミットします。ワークフローとバージョン更新を含む `tsuzuki-app/tsuzuki` のリリース用コミットに新しいバージョンタグを付けます。プッシュ前に `git remote get-url origin` で、送信先が非公開の開発用リポジトリではなく `tsuzuki-app/tsuzuki` になっていることを確認してください。たとえば `git tag -a v0.1.3 -m v0.1.3` のあとに `git push origin refs/tags/v0.1.3` を実行します。
- 両 OS の配布ファイルとチェックサムを下書きにアップロードしてから、最新リリース（Latest）として公開します。公開前に失敗した場合は、再実行で下書きの生成済みアセットを差し替えられます。公開済みのリリースはワークフローで上書きされません。
- 各リリースには `Tsuzuki-Setup-x64.exe` と `Tsuzuki-macos.dmg` も含めます。次の URL は常に最新のインストーラーをダウンロードするので、リリースのたびにウェブサイトを更新する必要はありません: `https://github.com/tsuzuki-app/tsuzuki/releases/latest/download/Tsuzuki-Setup-x64.exe` と `https://github.com/tsuzuki-app/tsuzuki/releases/latest/download/Tsuzuki-macos.dmg`。GitHub の最新リリースは下書きとプレリリースを対象外とします。また、サインインなしでダウンロードできるのはリポジトリが公開されている間だけです。

## 告知前に公開ダウンロードを確認する

1. GitHubにサインインしていないブラウザーで[公式サイト](https://tsuzuki-app.github.io/)を開き、サイトのボタンからWindows版とmacOS版をダウンロードします。両方とも古いリリースではなく、予定したGitHubのリリースタグから取得できることを確認します。
2. 同じリリースから各ファイルに対応する `.sha256` を取得し、実際にダウンロードしたファイルを[配布ファイルの検証手順](#ダウンロードしたファイルを検証する)に沿って確認します。ビルド来歴証明が公開されている場合はそれも検証します。来歴証明の確認にGitHub CLIでログインしても、未ログインでのダウンロード確認の代わりにはなりません。
3. 取得した配布物を対応OSでインストールして起動します。できればTsuzukiを入れたことのない環境を使い、公証済みのMac版は「このまま開く」などの例外許可なしで起動することを確認します。告知前に、対象タグと通った確認項目を記録します。
