# TsuzukiのWindows版

[English](README.md) · **日本語** · [Tsuzuki](../../README.ja.md)

Windowsシェルは [Rustコア](../../core/README.ja.md) の `PlatformHost` を実装し、入力欄の読み取り、画像の取得とOCR、候補表示、入力イベント、認証情報の保管を担当します。

## インストーラーを作成する

Inno Setup 6.5以降と Microsoft Edge WebView2 Evergreen Bootstrapper を用意します。Inno Setup の `Languages` フォルダーに `ChineseSimplified.isl` または `ChineseTraditional.isl` がなければ、[Inno Setupの翻訳ページ](https://jrsoftware.org/inno-setup/translations)から追加します。リポジトリのルートで次を実行してください。

```powershell
.\platforms\windows\installer\build.ps1 -InnoCompiler 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' -WebViewBootstrapper 'C:\Downloads\MicrosoftEdgeWebview2Setup.exe'
```

Windows x64用のインストーラーとSHA-256チェックサムの既定の出力先は `target/installer/` です。署名する場合は、タイムスタンプのオプションと `$f` を含むInno Setupの署名コマンドを `-SignCommand` に渡します。Inno Setupは同梱前の `tsuzuki.exe`、アンインストーラー、セットアップに署名します。リリース用ワークフローはSSL.com eSigner向けの [`esigner-sign.ps1`](installer/esigner-sign.ps1) を使います。

セットアップは標準権限で実行されます。AIサービスへの情報共有の同意は、インストーラーではなく初回案内で確認します。WebView2が未導入の場合、その取得にはインターネット接続が必要です。アンインストール後も、設定、メモリ、認証情報は保持されます。[インストーラーのソース](installer/)を参照してください。

## 設定と保存先

| 保存先 | 内容 |
| --- | --- |
| `%APPDATA%\Tsuzuki` | `config.toml` と `MEMORY.md` |
| `%LOCALAPPDATA%\Tsuzuki\webview2` | WebView2のプロファイル |
| `%LOCALAPPDATA%\Tsuzuki\logs` | 旧バージョンのリクエストログ。起動時に削除します。 |
| Windows資格情報マネージャー | APIキーをHTTPS接続先ごとに `Tsuzuki:<エンドポイントURL>` として保存します。 |

設定項目については[コアの設定](../../core/README.ja.md#設定)を参照してください。

## Windows固有の処理

- **入力欄の取得**はUI Automationを優先し、必要に応じて対応するWin32の編集コントロールをウィンドウメッセージで読み取ります。PowerPointのスライドやノートではオブジェクトモデルも使います。取得はUIスレッドの外で行い、制限時間を設けています。
- **Googleドキュメント。** このリリースでの動作は未確認です。**ツール → ユーザー補助機能**のスクリーンリーダーと点字のサポートは検証時に試せますが、有効にしても動作するとは限りません。まず補完を試すなら、ChromeまたはEdgeでGmailの未送信の下書きを使ってください。
- **IME**の変換中と判定した場合は補完を見送ります。利用可能な場合はUI Automationの `TextEditPattern` を使い、必要に応じてIMEのモードと直近のキー入力も参照します。判定はフォーカス中のコントロールが提供する情報に依存します。
- **候補表示と挿入**では、クリックを通すレイヤードウィンドウを使い、編集欄にフォーカスを残します。標準のEditとRichEditには `EM_REPLACESEL` を使い、それ以外にはクリップボード経由で貼り付け、対応形式の元データを復元します。診断時は `TSUZUKI_INSERT_METHOD` に `auto`、`message`、`keys`、`paste` を指定できます。
- **ブラウザーの取得処理**では、EdgeのInPrivateまたはChromeのシークレットモードを検出した場合、入力欄と画像の取得を見送ります。Chromium系とFirefox系では、フォーカスがあるページ領域を特定できない場合、画像を添付しません。

[入力欄の取得](src/field.rs)、[IME判定](src/ime_logic.rs)、[挿入](src/insert.rs)、[画像の取得](src/window_image.rs)を参照してください。

## 診断とテスト

サポートに入力欄の問題を報告する場合は、Shiftキーを押しながら通知領域のTsuzukiアイコンを右クリックし、**入力欄を診断（3秒後）** を選びます。3秒以内に対象のアプリに戻り、入力欄にフォーカスを合わせます。診断結果には、WindowsのUIオートメーションで検出できた情報や、補完をスキップした理由が表示されます。入力した本文は含まれません。共有する場合は、内容を確認し、診断結果を開いたままCtrl+Cを押してコピーします。

| オプション | 動作 |
| --- | --- |
| `--diagnose-input` | 入力欄の検出状況と見送り理由を表示します。入力本文は出力・送信しません。 |
| `--log-to-console` | 補完の開始と終了、所要時間、エラー、入力欄の状態変化を出力します。 |
| `--log-content` | 伏せ字処理後の送信テキストと候補も出力します。私的な内容が含まれる場合があります。 |
| `--trace-native` | Windows側での入力欄の取得、入力イベント、挿入などの処理を追跡します。 |
| `--overlay-demo` | AIサービスに接続せずに候補と通知の表示を確認できます。 |
| `--config-dir PATH`、`--data-dir PATH` | テスト時の設定フォルダーとローカルデータフォルダーを指定します。 |

リポジトリのルートで `cargo test -p tsuzuki-windows` を実行します。OSに依存しないロジックのテストはWindows以外でも実行できます。UI Automation、OCR、WebView2、テキスト挿入の実機テストには、操作可能なWindowsセッションを使います。クリップボードや対応するIMEを利用できない場合、一部のテストは自動でスキップされます。

トレイアイコンの各状態を、機密情報をマスクしたときのチェックの有無とあわせて、100%から200%のディスプレイスケーリングの実サイズと拡大表示で比較するには、`cargo run -p tsuzuki-windows --example tray_icon_preview -- tray-icons.html` を実行してページを開きます。どのOSでも実行できます。
