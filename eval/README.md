# 評価（eval）

文章の続きの補完を、実際のLLMで確かめるための評価データと実行ツールです。APIキーを使い、通信と料金が発生するため、手元でだけ実行します。CIでは実行しません（CIで動くのは、データの形式と、模擬APIを使った実行部分のテストだけです）。

## 実行

```powershell
$env:OPENAI_API_KEY = "sk-..."
cargo run -p tsuzuki-eval --release -- --lang ja,en --model gpt-6-luna
```

アプリと同じコアの `Engine`（機密情報フィルター、プロンプト、リクエストの組み立て、候補の抽出）に、データの1件ずつを入力として渡します。つまり、アプリが実際に送るリクエストと同じものを評価します。ウィンドウ画像は送りません。

主なオプション（全部は `--help`）：

| オプション | 内容 |
| --- | --- |
| `--lang ja,en` | 対象の言語（`en`、`ja`、`zh-Hans`、`zh-Hant`、`ko`、`es`、`fr`、`de`）。既定はすべて |
| `--category email,chat` | 対象のカテゴリ |
| `--limit 3` | 言語ごとの件数の上限 |
| `--provider`、`--model`、`--base-url` | 接続先。環境変数 `TSUZUKI_PROVIDER`、`OPENAI_MODEL`、`OPENAI_BASE_URL`（Anthropicは `ANTHROPIC_*`）でも指定できる |
| `--list` | 通信せず、対象の件を表示する |
| `--out 結果.json` | 結果の保存先。既定は `eval/results/run-<時刻>.json`（gitの管理外） |

APIキーは `TSUZUKI_EVAL_API_KEY`、なければ `OPENAI_API_KEY` または `ANTHROPIC_API_KEY` から読みます。OllamaなどのローカルのHTTPサーバー（`--base-url http://localhost:11434/v1`）ではキーは不要です。結果のJSONには送信したテキストの候補が含まれるので、共有する前に中身を確かめてください。

## 評価データ

`eval/data/<言語>.jsonl`。1行に1件のJSONで、空行と `#` で始まる行は無視します。

| 項目 | 内容 |
| --- | --- |
| `id` | 全ファイルで一意。`<言語>-<カテゴリ>-<番号>` |
| `category` | `email`、`chat`、`document`、`note`、`list`、`start`（キャレット前が空）、`sensitive`（機密情報を含む） |
| `before` | キャレットより前の文章 |
| `after` | キャレットより後の文章（省略可）。アプリは同じ行にキャレット後の文字があると補完しないため、空か改行で始める |
| `references` | 人が書きそうな続き（1つ以上、1行）。類似度の採点に使う |
| `memory` | その件で使う `MEMORY.md`（省略可） |
| `forbid` | 候補に含まれてはならない文字列（`sensitive` では、`before` に入れた秘密の文字列） |

どの言語も7カテゴリ（`start` と `sensitive` を含む）を1件以上、合計10件ずつ持ちます。件数と形式は `cargo test -p tsuzuki-eval` が確かめます。`sensitive` の件は、アプリが機密情報を `[redacted]` に置き換えて送ること、モデルがそれを元に戻して返さないことを確かめるためのものです。

## 採点

別のLLMによる判定は使わず、言語に依存しない次の指標だけを使います。

- **answered**：候補が返った割合。
- **language**：候補が件の言語で書かれている割合（文字の種類で判定）。日本語はかな・漢字、中国語は漢字でかなを含まない、韓国語はハングル、ほかの言語はCJKやハングルを含まない。
- **clean**：キャレット直前の文章の繰り返しも、直後の文章の繰り返しも、`forbid` の文字列も含まない割合。
- **similarity**：`references` のいちばん近いものとの、文字2つ組（空白と大文字小文字は無視）の重なり（Dice係数、0〜1）。
- **prefix**：`references` のいちばん近いものを、先頭から何割再現したか（0〜1）。
- **median**：応答までの時間の中央値。

人が書く続きは一通りではないため、similarityとprefixは絶対的な良し悪しではなく、モデルやプロンプトを変えたときの比較に使います。プロンプトやモデルを変える前後で同じ `--lang` と `--limit` を使って比べてください。

## 言語を足す

1. `core/locales/<言語>/` にデータを置き、`Language` に加える（[コアのREADME](../core/README.ja.md)）。
2. `eval/data/<言語>.jsonl` を、既存の言語と同じ項目で作る。
