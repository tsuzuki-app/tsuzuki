# Tsuzuki

[English](README.md) · **日本語**

Tsuzukiは、書きかけの文章の続きをカーソルの位置に提案する、Windows・macOS向けのオープンソースアプリです。いつものアプリで文章を書きながら、**Tab**で候補を挿入し、**Esc**で閉じられます。

[**公式サイト・デモ**](https://tsuzuki-app.github.io/ja/) · [GitHub Releases](https://github.com/tsuzuki-app/tsuzuki/releases)

## Tsuzukiが送信する情報

候補を生成するとき、Tsuzukiはカーソル周辺の文章と、任意で登録した `MEMORY.md` の文脈を、設定したAIサービスに送ります。ウィンドウの画像取得が有効で利用できる場合は、作業中のウィンドウ画像も送ることがあります。これらのデータは設定先に直接送られ、Tsuzukiの開発元には送られません。

機密情報は送信前に端末上で検査し、検出した内容は伏せ字や黒塗りにするか、送信を見送ります。ただし、見落とすこともあります。画像の送信をオフにしたり、機密情報を扱う間だけ補完を一時停止したりできます。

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
