# 音声解析の固定版比較

macOS arm64 で、Nota の固定版 `ea4778c2d0b1048340542d955fdaec28642636e7`
と NDMS の Release CLI を同じ合成入力で比較する。必要なものは .NET 10 SDK、
Python 3.11 以降、固定版からビルドした `Nota.Infrastructure.dll`、
`Nota.Application.dll`、`Nota.Engine.dll` と、NuGet の
`Microsoft.ML.OnnxRuntime.Managed` 1.23.2 に含まれる
`Microsoft.ML.OnnxRuntime.dll`（net8.0 版）。

モデルディレクトリには `nmp.onnx`、`htdemucs.onnx`、
`libonnxruntime.1.23.2.dylib` を置く。固定版のモデルカタログに記載された
サイズと SHA-256 を実行前に照合する。`ndms` は
`cargo build --locked --release -p ndms-cli` でビルドする。モデル、ランタイム、
NuGet パッケージは事前に用意する。プローブ実行中にダウンロードは発生しない。

```sh
mkdir analysis-parity
python3 tools/reference/analysis/run.py \
  --rust-cli "$NDMS_CLI" \
  --managed-dir "$NOTA_MANAGED_DIR" \
  --managed-ort "$ONNX_MANAGED_DLL" \
  --models "$MODELS_DIR" \
  --output analysis-parity
```

10 秒の合成 WAV を生成し、ハッシュを確認して両側に渡す。440 Hz の
校正トーンと単発インパルスを含む。同じ WAV を再利用する場合は
`--calibration` で指定できる。`--output` は既存の空ディレクトリを指定する。

一回の実行で以下を検査する。

- Basic Pitch のノートの数、MIDI ピッチ、タイミング、振幅。
- HTDemucs の4ステムの順序、48 kHz ステレオのフレーム数と配置。
- 固定版の `ClipAi.WriteStem` が書いた PCM24 と、NDMS がバンドルに保存した
  Float32 のデコード後の最大絶対差。許容差は PCM24 の3量子化ステップ。

`result.json` には入力ハッシュ、比較結果、固定版の書き出し前ピークと
実測時間を記録する。経過時間にはモデル検証、セッション生成、成果物の
保存も含まれる。`*.out` と `*.err` に両側の出力、`*.nota` に NDMS の
解析結果、`*.wav` に固定版のステムと合成入力を残す。
