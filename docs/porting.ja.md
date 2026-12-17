# プラットフォームのシェルを書く

[English](porting.md) · **日本語**

このガイドは、OSごとのシェルがTsuzukiのために用意すべきものと、共通のコードに任せてよいものをまとめたものです。両者の間の約束事を示します。プラットフォームごとの技術の選択（どのアクセシビリティAPI、ウィンドウのツールキット、秘密情報の保管先を使うか）は決めていません。シェルを書く人が決めてください。分け方の理由は[設計ドキュメント](architecture.ja.md)を参照してください。

## 共通のものとプラットフォームごとのもの

| 共通（作り直さない） | プラットフォームごと（シェル） |
| --- | --- |
| フィールドを読むタイミング、待機、送信、取り消し、結果の表示: [コア](../core/README.ja.md)の `Engine` | フォーカスのある入力欄を見つけ、キャレット前後の文章を読む |
| プロバイダーとの通信、ChatGPTのサインイン、モデル一覧、リクエストの組み立て | キャレットの画面上の位置を求め、待機中の点と候補を描く |
| 機密情報の検査、言語ごとの規則、メモリの上限 | 受け入れたテキストを入力欄に入れる |
| `config.toml`、`MEMORY.md`、設定画面のバックエンド | 入力イベント（キー入力、キャレットとフォーカスの変化）の監視 |
| 初回案内（[ui/settings](../ui/settings/)、8言語） | ウィンドウ画像の取得とローカルOCR |
| トレイの状態と文言（`status` モジュール） | Webページを載せるウィンドウ、トレイやメニューバーの項目、通知 |
| | 秘密情報の保管、ログイン時の自動起動、リンクを開くこと |

方針はコアに置いてください。OSに依存しない判断（入力欄が補完の対象になるか、応答をどう切り詰めるかなど）はコアに置くと、すべてのシェルが同じ判断を使い、同じテストで確認できます。シェルに置いてよいのは、OSの報告の仕方のせいで必要になる判断だけです。

## 補完の約束事: `PlatformHost`

シェルは `Engine::new(paths, host)` で `Engine` を作ります。`host` は [`PlatformHost`](../core/src/host.rs) を実装したものです。シェルは観測したことをエンジンに伝え、エンジンの呼び出しに答えます。

**シェルがエンジンを呼ぶもの:**

- `activity(kind)`: 観測した `ActivityKind`（`Input`、`CaretMoved`、`FocusChanged`、`TitleChanged`）ごとに呼びます。呼ぶたびに、今の試行を取り消して待機をやり直します。
- `accept()`: 利用者が候補を受け入れたときに呼びます。`dismiss()` は断ったときです。`accept()` は `PlatformHost::insert` を通して挿入します。

**エンジンがシェルを呼ぶもの**（エンジン自身のワーカースレッドから呼ばれ、シェルのUIスレッドからは呼ばれません）:

| メソッド | シェルがすること |
| --- | --- |
| `capture(want_image)` | フォーカスのある入力欄を読みます。使える入力欄がなければ `None` を返します。`before` はキャレットの前の最大4,000 UTF-16コード単位、`after` は後ろの最大2,000です。`has_selection`、物理画面ピクセルでのキャレットの矩形、文字の向きを設定します。`want_image` のときは、ウィンドウ画像とローカルOCRの結果も付けます。 |
| `capture_preflight`、`capture_after_idle`、`capture_is_current` | 任意です。待機の前は読むのが安く、後は高いときや、別の文脈にフォーカスが移ったと分かるときに使います。既定は `capture` を呼びます。 |
| `insert(insertion)` | 読み取った入力欄のキャレット位置にテキストを入れます。入力欄が変わっていたら、推測せず `Failed` を返します。 |
| `show_pending`、`show_suggestion`、`hide` | キャレット位置に、待機中の表示と候補を描き、更新し、消します。 |
| `prediction_checking`、`prediction_scheduled`、`prediction_skipped` | 任意の状態通知です。トレイのアイコンに使います。 |
| `notify(notice)` | レート制限、キーがないこと、検査の動作を利用者に伝えます。`Notice` に機密情報の本文は入りません。 |
| `secret_get`、`secret_set`、`secret_delete` | 認証情報をOSの秘密情報の保管先に保存します。 |

見落としやすい決まり:

- 表示のメソッドは、エンジンが状態のロックを持っている間に呼ばれます。その中から `Engine` を呼び戻さず、別のスレッドに処理を回してください。
- ウィンドウ画像は、ローカルでOCRが動き、バウンディングボックス付きの単語が得られたときだけ、コアが送信します。OCRがなければ、画像なしで返してください。画像をシェルが別の場所に送ってはいけません。
- 読み取った文章、画像、メモリを、ログ、一時ファイル、クラッシュレポートに書き出さないでください。
- キャレットの高さは行の高さです。空の入力欄では、キャレットの位置が分かり、プレースホルダーの証拠もないときだけ、正の高さを返します。それ以外では、コアは文字が入るまで待ちます。

## 設定画面

[ui/settings](../ui/settings/) の共通ページは、素のHTMLとJavaScriptです。シェルはWebビューでこれを表示し、Webビューをコアの設定バックエンドにつなぎます。

1. ファイルは `tsuzuki_core::settings_page::assets::asset(path)` から配ります（ページはプログラムに組み込まれています）。Webビューが他のページへ移動しないよう、`is_own_address(url)` で確認します。
2. ページの `window.ipc.postMessage(text)` を `ipc::handle`（後で答えるものは `handle_with`）に渡し、返事を `window.tsuzukiReply(reply)` で返します。メッセージは `{"id", "cmd", "args"}`、返事は `{"id", "ok", "value"}` または `{"id", "ok": false, "error"}` です。メッセージにはAPIキーが入ることがあるため、ログに出さないでください。
3. [`Shell`](../core/src/settings_page/backend.rs) を実装し、エンジン、`AppPaths`、言語とともに `PageBackend` に渡します。`Shell` が受け持つのは、秘密情報の保管、ログイン時の自動起動、リンクを開くこと（ブラウザーでのサインイン用）、ウィンドウを閉じることなど、OSにしかできないことです。設定が変わったことやChatGPTのサインインを確認したことを知らせる任意のフックもあります。
4. 1つのプラットフォームにしかないもの（たとえば利用者が与える許可）は、`platform_state()` と `platform_action()` を通します。ページが名前でシェルに頼み、`ui/settings` のページは、そのプラットフォームだと報告されたときだけ対応する部品を出します。共通のページは、これらのフックがなくても動く必要があります。

ページがすでにしていることのために、新しいプラットフォームが共通ページを変える必要はありません。プラットフォーム固有の文言や部品が必要なら、ページにプラットフォームごとの変種として足し（`common.js` が `Mac` の接尾辞を解決する方法を参照）、他のプラットフォームには影響させないでください。

## ファイルと設定

`AppPaths` がユーザーごとのフォルダーを持ちます。`config.toml` と `MEMORY.md` は設定のフォルダー（Windowsは `%APPDATA%\Tsuzuki`、macOSは `~/Library/Application Support/Tsuzuki`）に置きます。コアは `config.toml` を厳密に読み、一時ファイルに書いてから置き換えるので、シェルはファイルを直接編集せず、エンジンを通して設定を読み書きしてください。環境変数は読みません。

## トレイやメニューバーの状態

コアの `status` モジュールが、エンジンのイベントを、トレイのアイコンとツールチップに出す状態に変えます。文言（`TrayTexts`）と点の色も含みます。シェルはその結果を描くだけなので、どのプラットフォームでも同じ状態が同じ意味になります。

## 既存のシェル

動いている例として読んでください。コピーするひな形ではありません。それぞれがOSの事情を反映しています。

| 項目 | Windows（[platforms/windows](../platforms/windows/)） | macOS（[platforms/macos](../platforms/macos/)） |
| --- | --- | --- |
| 入力欄とキャレットの読み取り | `field.rs`、判断は `field_logic.rs` | `main.swift`、判断は `Logic/ShellLogic.swift` |
| 入力イベント | `input.rs`、`input_logic.rs`、`ime_logic.rs` | `main.swift` |
| 挿入 | `insert.rs`、`insert_logic.rs` | `main.swift`、`Logic/ShellLogic.swift` の `insertText` |
| 重ねて表示するもの | `overlay.rs`、`render.rs` | `main.swift`、`PendingDots.swift` |
| ウィンドウ画像とOCR | `window_image.rs`、`capture_worker.rs` | `WindowCapture.swift`、`Logic/TextRecognition.swift` |
| 秘密情報 | `secrets.rs` | キーチェーン |
| 設定画面 | `settings_window.rs`、`settings_shell.rs` | `GuideWindow.swift`、`ffi/src/lib.rs` |
| コアとの接続 | Rustの直接呼び出し | UniFFI（[platforms/macos/ffi](../platforms/macos/ffi/)） |

## 検証

- プルリクエストの前に、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` を実行してください。CIは `main` へのpush（文書だけの変更を除く）ごとにLinuxでこれらを実行するので、コアや `ui/settings` の変更は、どのプラットフォームのネイティブなライブラリがなくても通る必要があります。
- コアのテストは偽の `PlatformHost` を使います。新しいシェルも、自分の判断ロジックを同じ方法で試せます。OSを呼ばない判断は、Windowsシェルの `*_logic.rs` のように、どのプラットフォームでもビルドしてテストできるモジュールに置いてください。
- ネイティブな動作は実機で確認が必要です。そのプラットフォームで大事なアプリの種類を試し、試したアプリと操作を記録して、プルリクエストに書いてください。
- 共通の部分を変えたときは、確認できなかったプラットフォームを書いてください。他の人がそこを確認できます。
