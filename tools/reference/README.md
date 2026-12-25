# 元の Nota の基準出力を再生成する

macOS arm64 で実行する。Xcode Command Line Tools、CMake 3.24 以降、.NET 10 SDK、Rust 1.85 以降、Python 3 が必要。新規ビルドでは依存パッケージの取得にネットワークを使う。

ローカルの Nota チェックアウトと、既存の空ディレクトリを指定する。

```bash
mkdir nota-capture
bash tools/reference/capture.sh ../nota nota-capture
```

固定コミット `ea4778c2d0b1048340542d955fdaec28642636e7` の `git archive` を一時ディレクトリでビルドする。実行時のデータとビルドログもそのディレクトリに置く。

`impulse.wav` から、48 kHz、8,192 フレームの左右交互 f32le PCM `reference.pcm` を生成する。左右のピークはフレーム 257 と 513 に出る。128、64、512 フレームのオフライン処理とデバイスブロック処理を、Rust のプローブから元版の C ABI を使って検査する。実機は開かない。

元版の .NET API で版なしと v1〜v39 の最小マニフェストを読み込み、v40 を拒否する。`source.nota` と `copy.nota` を再読込して PCM を照合する。`tests/reference/offline128.f32le` があれば、そのファイルとも完全一致を確認する。

最後に書く `capture.json` に、元版のコミット、実行環境、検査結果、生成物の SHA-256 を記録する。元版ライブラリの絶対パスは一時ディレクトリを指す。`capture.json` と元版のバイナリはローカルに置く。

## Rust が別名保存した合成バンドルを検査する

```bash
mkdir nota-save-as-check
bash tools/reference/capture.sh ../nota nota-save-as-check --check-save-as fixture-saved.nota
```

`source.nota` と同じ 1 トラック、1 クリップの合成 v39 バンドルを対象にする。`extraProbe` の値 7 と `samples/` 内の WAV を持つ別名保存結果を指定する。マニフェストと WAV を一時ディレクトリに複製し、元版の .NET API で開き、PCM を `reference.pcm` と照合する。
