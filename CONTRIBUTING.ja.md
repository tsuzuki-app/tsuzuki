# Tsuzukiの開発に参加する

[English](CONTRIBUTING.md) · **日本語**

不具合の報告や改善の提案は [GitHub Issues](https://github.com/tsuzuki-app/tsuzuki/issues) へお寄せください。不具合を報告するときは、OSとそのバージョン、該当する場合は再現したアプリ、再現手順、期待した動作を記載してください。

## 変更を準備する

[`tsuzuki-app/tsuzuki`](https://github.com/tsuzuki-app/tsuzuki) の `main` を起点に作業ブランチを作成します。リポジトリへの書き込み権限がない場合は、フォークを使ってください。

WindowsとmacOSでのビルドに必要なものは[ビルド手順](README.ja.md#ソースからビルドする)に、各コンポーネントの責務とプライバシーの扱いは[設計ドキュメント](docs/architecture.ja.md)に、シェルが依存するものを変えるときや、新しいシェルを書くときは[プラットフォームのシェルのガイド](docs/porting.ja.md)に記載しています。機能追加や修正には、可能な範囲でユニットテストやエンドツーエンドテストを追加してください。

## 変更を検証する

コードを変更した場合は、どのOSでもよいので、リポジトリのルートから次のコマンドを実行してください。最後の3つはCIがLinuxで実行するため、共通のコアとUIの変更はLinuxでも通る必要があります。

```sh
cargo build --release --workspace
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

ネイティブのエディター連携を変更した場合は、そのプラットフォームのアプリで対象の動作を確認し、[GUIテスト手順](docs/gui-testing.ja.md)に沿って、使ったアプリと確認した操作を記録してください。共通のコアや `ui/settings` を変更した場合は、確認できなかったプラットフォームをプルリクエストに書いてください。

## プルリクエストを作成する

作業ブランチをプッシュし、ベースリポジトリを `tsuzuki-app/tsuzuki`、ベースブランチを `main` に指定してプルリクエストを作成します。変更内容、変更した理由、検証方法を記載してください。関連するIssueがあればリンクし、実施できなかった検証があれば明記してください。

Issueやプルリクエストでログ、スクリーンショット、その他のファイルを共有する前に、私的な文章や認証情報を取り除いてください。
