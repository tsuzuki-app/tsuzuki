# Tsuzuki(macOS版)

[English](README.md) · **日本語** · [Tsuzuki](../../README.ja.md)

macOS 13以降向けのシェルです。入力欄の読み取り、カーソル位置での候補表示、Tabでの挿入、ウィンドウ画像のOCRを担当し、候補はRustコアのエンジン(UniFFI経由)が作ります。Swiftで書いています。本文の保存やログ出力は行いません。テスト用に環境変数で有効にする状態ログ(本文とキーを含まない)だけがあります([動作確認の手順](../../docs/gui-testing.ja.md))。インストールや最新版の入手は[公式サイト](https://tsuzuki-app.github.io/)または[GitHub Releases](https://github.com/tsuzuki-app/tsuzuki/releases)へ。

## macOSでの連携

- **入力欄の読み取り。** `AXUIElement` で、フォーカス中の要素、本文、選択範囲、範囲の矩形を読みます。Safariなど WebKit はテキストマーカー、MuseはAXButtonの中の隠れた入力欄をテキストマーカーでたどって読みます。
- **キー入力。** `CGEventTap`(Tabを消費できる能動タップ)。アクセシビリティと入力監視の許可が必要です。
- **日本語入力。** 入力欄が `AXTextInputMarkedRange` を返すアプリ(TextEdit、Safari)はそれで変換中かを判定し、返さないアプリ(Pages、Keynote、Chrome)はキー入力から推定します。
- **候補の表示と挿入。** クリックを通し、フォーカスを奪わない `NSPanel` に表示します。挿入は `AXSelectedText` への書き込みを優先し、書けないときはペーストボードとCmd+Vで入れて元に戻します。
- **ウィンドウ画像。** ScreenCaptureKit(画面収録の許可が必要)とVisionのOCR。
- **秘密情報とUI。** Keychain、メニューバーの `NSStatusItem`(`LSUIElement` のエージェントアプリ)、初回案内はWKWebView。自動起動は `SMAppService`。
- **保存先。** `~/Library/Application Support/Tsuzuki`(`config.toml`、`MEMORY.md`)。

### 注意点

- **許可。** アクセシビリティ、入力監視、画面収録は別々の許可です。許可はコード署名に結びつくため、開発ビルドでは署名を固定します(下記)。
- **配布。** サンドボックスは使えません。Mac App Store外で配布する場合は、Developer IDで署名し、公証を受けたDMGを作ります。
- **座標。** Accessibilityは左上原点、AppKitは左下原点です。複数ディスプレイとRetinaに注意してください。
- **Chromium系(Chrome、Electron)。** `AXEnhancedUserInterface` を設定するまで、ページ内の入力欄が公開されません(`AXManualAccessibility` はChrome 158で効きません)。詳しくは「ほかのアプリの入力欄を診断する」を参照してください。ChromiumへのAPI要望は[issue 595844762](https://issues.chromium.org/issues/595844762)です。
- **ターミナル。** Accessibilityがほとんど使えないため、対象外です。
- **CI。** `macos.yml` が `swift test` とビルドを実行します。ネイティブの動作は実機でしか確認できません。

## Macでビルドする

XcodeまたはCommand Line Toolsを用意し、リポジトリのルートから実行します。

```sh
bash platforms/macos/build-prototype.sh "$PWD/target/TsuzukiLab.app"
open "$PWD/target/TsuzukiLab.app"
```

開発用のビルドです。署名には、キーチェーンにあるApple Development証明書を自動で使います。証明書は、XcodeでApple IDにサインインし、Settings → Accounts → Manage Certificates → 「+」→ Apple Development で無料で作れます(有料の開発者登録は不要)。証明書が無効と表示されるときは、[Apple WWDR中間証明書(G3)](https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer)をログインキーチェーンに入れます。別の証明書を使うときは `TSUZUKI_CODESIGN_IDENTITY` に名前かハッシュを、ad-hoc署名にするときは `-` を指定します。

証明書で署名すると、Team IDが付くため、アクセシビリティの許可もKeychainの「常に許可」も再ビルド後に保たれます。ad-hoc署名では、アクセシビリティの許可はバンドルID（org.tsuzuki.lab）に結びつけているので保たれますが、Keychainの確認は再ビルドのたびに出ます。署名方式を切り替えた直後は、一度だけ古い許可を消して付け直します。

```sh
tccutil reset Accessibility org.tsuzuki.lab
```

それでも再ビルド後に許可が外れる場合は、システム設定でこのアプリを許可し直し、結果を[GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues)に報告してください。

## テスト用のdmgを作る

アプリを「アプリケーション」へドラッグして入れる形のdmgを作ります。アイコンと背景は `scripts/make-art.swift` が描き、ウィンドウの配置はFinderのAppleScriptで設定します(ビルド中にFinderが一瞬開きます)。

```sh
bash platforms/macos/scripts/make-dmg.sh
```

`target/Tsuzuki.dmg` ができます(出力先は第1引数で変えられます)。中でアプリをビルドし、今の開発用証明書で署名します。再ビルドを省くときは `TSUZUKI_SKIP_BUILD=1` を付けます。

旧版 `v0.1.2` のDMGは、Developer IDでの署名や公証をしていない開発ビルドです。この節はDMGを自分で作るための手順で、現行版のインストール手順ではありません。公式の配布ファイルを検証するには、[リリースガイド](../../docs/releasing.ja.md)を参照してください。

配布用DMGを作るには、[Developer ID Application証明書と秘密鍵](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/)をキーチェーンに登録し、`xcrun notarytool store-credentials Tsuzuki` で[公証用の認証情報](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)を保存します。署名には `security find-identity -v -p codesigning` に表示される名前かハッシュを指定します。

```sh
TSUZUKI_DMG_SIGN_IDENTITY='Developer ID Application: Your Name (TEAMID)' \
TSUZUKI_NOTARY_PROFILE=Tsuzuki \
  bash platforms/macos/scripts/make-dmg.sh target/Tsuzuki-notarized.dmg
```

スクリプトはDMGに入れるアプリにHardened Runtimeを有効にして署名し、DMGにも署名してAppleへ提出します。承認後は公証チケットをDMGに添付し、検証します。

## 接続（ChatGPTサインイン優先）

既定のプロバイダーはChatGPTです。メニューバーのTsuzukiメニューから **はじめに** を開きます。

1. **AIに接続** で **ChatGPT Plus/Proでログイン** を選び、ブラウザーでログインしてTsuzukiに戻ります。モデルを選び、**次へ** を押して接続を確認します。
2. **パーソナライズ** でメモリを入力するか、**スキップ** を選びます。
3. **もう少しで完了** でアクセシビリティと画面収録を許可し、送信内容を確認して **送信を許可して次へ** を押します。最後に **Tsuzuki を使い始める** を選びます。

ログイン情報はKeychainに保存され、再起動後も接続は保たれます。解除するには、**はじめに** を開き直して **接続を解除** を選びます。

メニューバーの3つの点は、動作中は青緑、待機中は灰色、一時停止中は黄色、エラー時は赤になります。候補を取得している間は点が動き、機密情報を伏せたときは5秒間チェックマークが付きます。アイコンにポインタを合わせると状態の説明が表示されます。アクセシビリティの許可が必要なときなどは、アイコンの横にメッセージが表示されます。

### APIキー（任意）

**はじめに** の **AIに接続** にある **API接続** でサービスを選びます。APIキーを入力して **キーを保存** を押し、モデルを選んで **次へ** を押すと接続を確認できます。残りの手順を完了すると設定が反映されます。

APIキーは接続先ごとにKeychainに保存されます。接続設定は `~/Library/Application Support/Tsuzuki/config.toml` に保存されます。保存済みのキーを消すには、同じサービスとベースURLを表示して **削除** を選びます。

## メモリ（MEMORY.md）

**はじめに** の **パーソナライズ** で、好みの文体、用語、背景情報などを書き込むか、貼り付けます。**保存して次へ** で保存します。空欄のまま **スキップ** することもできます。あとから **はじめに** を開き直して編集できます。

メモリは `~/Library/Application Support/Tsuzuki/MEMORY.md` にプレーンテキストで保存され、候補の生成に使われます。このファイルを直接編集することもできます。使うのは、先頭から日本語で約2000字、英語で約4000字に収まる行です。機密情報として検出した箇所は伏せ、安全に伏せられない場合はメモリの送信を見送ります。

## ウィンドウ画像とOCR

ウィンドウ画像を使うには、macOS 14以降と画面収録の許可が必要です。画像取得が有効な場合、入力欄のあるウィンドウの画像を添付することがあります。対応するブラウザーでは、入力欄のあるページ領域だけを切り出します。ページ領域を確実に特定できないときは、ブラウザーのウィンドウ全体に切り替えず、画像を送らずに文章だけで補完します。

- **OCRと機密情報の黒塗りはMac上で行います。** 検出した機密情報を黒塗りした画像をAIサービスに送ります。画像の切り出しやOCRに失敗した場合、または機密情報を黒塗りできない場合は、文章だけで補完します。
- **画面収録の許可。** 初回案内の **もう少しで完了** では、アクセシビリティと画面収録の両方を許可すると次へ進めます。macOSからTsuzukiを開き直すよう求められた場合は、同じ画面から再開します。初回案内をすでに終えている場合は、起動時にmacOSが一度だけ許可を求めます。
- **処理時間。** 実機の測定では、1280×800の画面いっぱいの文字（日本語と英語、約30行）で、OCRに約0.16秒かかります。撮影とOCRを合わせて4秒で打ち切り、間に合わなければその補完は文章だけです。この Mac で初めてVisionを使うときだけ、モデルの準備に数十秒かかることがあるため、起動時に小さな画像で先に読み込んでおきます。撮影は一度に一つだけです。

## 自動テスト

入力欄の判定、カーソル位置の計算、日本語IMEの変換状態の推定、候補の挿入、送信の許可、メニューバーの状態などは `Logic/ShellLogic.swift` で扱います。アプリを起動せず、アクセシビリティの許可なしでテストできます。これらの判定を変更するときは、`Tests/ShellLogicTests` にテストを追加してください。

```sh
swift test --package-path platforms/macos
```

Xcodeが必要です(Command Line ToolsだけではXCTestがありません)。GitHub Actionsの `macos.yml` が、ビルドの前に同じテストを実行します。

## 動作を確認する

対象アプリごとの確認項目と、状態ログ(`TSUZUKI_STATE_LOG`)の使い方は、[実際のアプリでの動作確認](../../docs/gui-testing.ja.md)にあります。

1. アプリを起動すると、補完が自動で始まります。アクセシビリティの許可が必要な場合は、メニューバーにあるTsuzukiのアイコンの下に通知カードが出ます。システム設定で許可してから、メニューの **補完を再開** を選びます。
2. TextEditやメモの新規書類などを開き、ABCなどのキーボード配列で入力します。少し待つと候補が出る想定です。文章の途中でも、カーソルが行末にあれば候補が出ます。カーソル以降の文字(最大2000文字)もコアに渡し、同じ行のカーソルの後ろに文字があるときは、コアが補完を止めます。
3. 物理Tabで候補を一度だけ挿入できることを確認します。Esc、キャレットの移動、文字列の選択、別アプリへの切り替えでは候補が消えることを確認します。候補がないときのTabは通常どおり動く想定です。
4. 日本語IMEなどの入力メソッドに切り替え、変換中(未確定文字列がある間)は候補が消え、確定後は候補が出ることを確認します。未確定文字列の有無は `AXTextInputMarkedRange` で判定します。これを返さないアプリ(Pages、Keynote、Chromeなど)では、キー入力から推定します(下記の既知の制限を参照)。
5. メニューの **補完を一時停止** で止め、**補完を再開** で戻します（表示はシステムの言語に合わせます）。一時停止は次の起動後も続きます。**Tsuzukiを終了** で終了します。

### 既知の制限

- Webページの外にある1行の入力欄（ネイティブアプリの検索欄など）は、アドレスバーと区別できないため補完の対象外です。複数行の欄（メモ、TextEditなど）とWebページ内の欄は対象です。Webページ内では、`role="combobox"` の検索欄（Google検索など）も、書き込める場合は対象です。
- Webページの外の欄では、説明文や識別子に単語として `url`、`address`、`location` を含むものも対象外です。
- 日本語などの入力メソッドがオンのときは、変換中の文字がないときだけ補完します。TextEditやSafari（AppKitとWebKit）は、変換中の範囲（`AXTextInputMarkedRange`）を入力欄が答えます。PagesとKeynote、Chrome（Chromium、Electron）は答えないため、キー入力から推定します。文字を打つと「変換中」とみなし、Returnで確定する、入力欄が打つ前の内容に戻る、クリックする、別の入力欄に移る、のどれかで解除します。Returnを使わずに確定した場合は、次のReturnやクリックまで補完が出ません。Keynote、Pages、Chromeで確認済みです。

## ほかのアプリの入力欄を診断する

Optionキーを押しながらメニューバーのTsuzukiメニューを開き、**入力欄を診断（3秒後）** を選びます。3秒以内に対象のアプリに戻り、入力欄にフォーカスを合わせます。診断結果には入力欄の種類、編集可否、本文の長さ、選択範囲、カーソルの矩形などが表示されます。入力した本文は含まれません。サポートに共有する場合は、内容を確認してから **診断結果をコピー** を選びます。

Chromeは、プローブの開始時に設定するAXEnhancedUserInterfaceで入力欄を公開します（設定の戻り値は-25208でも有効です。AXManualAccessibilityはChrome 158では-25205で効きません）。Chromeのcontenteditableは文字範囲の矩形が空になるため、直前の文字のテキスト子要素で矩形を取ります。AXSelectedTextRangeのオフセットはブロック間の改行を数えないため、AXValueと照合してオフセットを合わせます。ブロックの行末と次のブロックの行頭（空行を含む）は同じオフセットになり区別できないので、`caret rect usable via: ambiguous (block boundary)` と表示します。`probe-contenteditable.html?c=paras` のように開くと、構造別のテスト用ページになります（タイトルに期待するキャレット位置が入ります）。結果は[GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues)に貼ってください。

### IMEでのキャレット位置の確認（手動）

自動操作が難しいため、実機で次の手順で確認します。テスト用ページは `platforms/macos/probe-contenteditable.html` です（`?c=base`、`?c=ja` など）。

1. Chromeでテスト用ページを開き、入力欄をクリックします。入力ソースを日本語IMEなどに切り替えます。
2. 変換前の未確定文字列を入力し（例: 「にほん」）、確定も変換もせずに、Optionキーを押しながらTsuzukiメニューを開き、**入力欄を診断（3秒後）** を選びます。3秒以内にChromeへ戻り、入力欄にフォーカスがある状態にします。
3. 次の項目を記録します。`selection` の位置と長さ、`caret rect usable via:` の経路、キャレットの矩形。変換中はAXの選択範囲が未確定文字列を含むか、キャレットがその末尾か先頭かも確認します。
4. 変換候補を選んで確定した後、もう一度プローブして同じ項目を記録します。
5. 目視と比べます。画面上のキャレット、または未確定文字列の下線の末尾が、矩形の右端(x + 幅)と合っているかを見ます。スクリーンショットを撮り、矩形の位置を重ねて確認してもかまいません。
6. 結果を[GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues)に貼ります。TextEditとSafariでも同じ手順を試すと、比較できます。

補完は、未確定文字列がある間は停止します(上記4の確認とは別の動作です)。
