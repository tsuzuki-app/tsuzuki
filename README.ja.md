# Tsuzuki

[English](README.md) · **日本語**

Tsuzukiは、Windows・macOS向けの無料・オープンソースのAI文章補完アプリです。いつものアプリでメールやチャット、メモを書いていて入力を少し止めると、カーソルの位置に続きが表示されます。**Tab**で候補を挿入し、**Esc**で閉じられます。

- **ウィンドウに表示されている内容を踏まえます。** たとえばメールの返信では、相手が提示した候補日時や打ち合わせの所要時間を踏まえて、返信の続きを提案します。
- **書き手の好みに合わせます。** たとえば、取り込んだAIメモリに「小さなお店を巡るのが好き」とあれば、旅行プランを頼むプロンプトに寄り道の時間を盛り込むよう提案できます。

試すには、GitHub Releasesからインストーラーを入手し、初回設定でAIサービスを接続してください。Tsuzuki本体は無料で、AIの利用料は選んだサービスによって異なります。

[**公式サイト・デモ**](https://tsuzuki-app.github.io/ja/) · [**GitHub Releasesからダウンロード**](https://github.com/tsuzuki-app/tsuzuki/releases)

## 使いたいAIを選ぶ

- **ChatGPT Plus・Proを契約している。** ChatGPTでログインすると、契約中のプランの利用枠で使えます。ChatGPT Freeには対応していません。
- **まず無料で試したい。** GeminiやOpenRouterの無料枠を、APIキーを使って試せます。
- **使いたいAIサービスが決まっている。** Gemini、Claude、OpenRouterなどにAPIキーで接続できます。互換性のあるローカルLLMサーバーにも接続できますが、動作は未確認です。

## Tsuzukiが送信する情報

候補を生成するとき、Tsuzukiはカーソル周辺の文章と、任意で登録した `MEMORY.md` の文脈を、設定したAIサービスに送ります。作業中のウィンドウ画像を取得・処理できた場合は、その画像も送ることがあります。これらのデータは設定先に直接送られ、Tsuzukiの開発元には送られません。

機密情報は送信前に端末上で検査し、検出した内容は伏せ字や黒塗りにするか、送信を見送ります。ただし、見落とすこともあります。機密情報を扱う間は、補完を一時停止できます。

実装を追うなら、[データの流れとプライバシーの設計](docs/architecture.ja.md)と[共通処理の仕様](core/README.ja.md)が入口です。補完の判断は共通の[Rustコア](core/)にあり、入力欄の読み取りや候補の表示は[Windows](platforms/windows/)・[macOS](platforms/macos/)がそれぞれ担当します。

## 配布ファイルを検証する

[GitHub Releases](https://github.com/tsuzuki-app/tsuzuki/releases)の同じリリースから、配布ファイルと対応するSHA-256チェックサムを取得します。チェックサムでファイルの内容が一致することを確認できます。ビルド証明がある場合は、どのリポジトリ、ワークフロー、ソースタグから作られたかも検証できます。

[検証コマンドとリリースタグからのビルド手順](docs/releasing.ja.md)

## ソースからビルドする

[Windows版ガイド](platforms/windows/README.ja.md)にはアプリとインストーラーのビルド方法、[macOS版ガイド](platforms/macos/README.ja.md)にはローカルビルド、権限、DMGの手順があります。特定のリリースと同じソースを使う場合は、[リリースタグからのビルド手順](docs/releasing.ja.md)を参照してください。

## 開発に参加する

不具合や改善の提案は[GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues)へ。入力や表示の不具合なら、OS、使っていたアプリと入力方式、サンプルの文章で再現する手順があると調べやすくなります。ログやスクリーンショットを共有する前に、私的な文章や認証情報は取り除いてください。

テストやプルリクエストについては[貢献ガイド](CONTRIBUTING.ja.md)を参照してください。

## ライセンス

[MIT](LICENSE)
