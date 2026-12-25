# NDMS

[Nota の固定版](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7) を Rust に移植しています。対象はアプリ 0.64.1、エンジン 0.42.1、保存形式 v39 です。開発中のため、動作確認には合成データか、バックアップのある曲の複製を使ってください。

[ロードマップと受け入れ条件](docs/roadmap.md) ・ [進捗と検証結果](https://github.com/geekjapan/NDMS/issues/1)

## 基準データを検証する

macOS arm64 と Rust 1.95.0 で検証しています。リポジトリのルートで実行してください。

```sh
cargo test --workspace --locked
cargo build --release --locked -p ndms-check
target/release/ndms-check verify tests/reference/reference.json
```

`tests/reference/` の入力は左右の異なる位置に一つずつインパルスを置いた合成 WAV です。`verify` はファイルの SHA-256、フレーム数、ピークを検証します。`compare` は別の 48 kHz ステレオ f32le 出力を全サンプル比較します。音声の最大絶対差は 0.000001 までです。製品の依存関係と実行結果を調べるには `run` を使います。実行しなかった検査は `NOT RUN` です。

元版を使って出力を作り直す手順は [tools/reference](tools/reference/README.md) にあります。元版のビルドは比較専用で、バイナリは同梱していません。

## ライセンス

NDMS は 2026 年 12 月に開始した Rust 移植版です。[AGPL-3.0-only](LICENSE) を適用します。

原作 Nota — Copyright (c) 2026 Nota DAW Team and contributors. [原作者・貢献者](AUTHORS) ・ [原作のライセンス資料](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7/LICENSES)
