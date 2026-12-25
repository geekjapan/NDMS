# 固定版 Nota と C ABI を照合する

`ndms-ffi` は Rust の `libnota_engine` を生成する。公開名と型は固定版 Nota の C ヘッダーに合わせる。基準の合成バンドルでは、元の `ProjectStore.Load` が Rust の C ABI を通じて読込と PCM 出力を行う。互換性の検査結果は関数、構造体、呼出元ごとに監査レポートで確認できる。

## 元のクライアントで試す

macOS arm64、Clang、Python 3.11 以降、.NET 10 SDK を使う。[P01 の固定版キャプチャー](../reference/README.md)でビルドした元の `Nota.Engine.dll` を用意する。`capture.json` の `library.path` が指すビルドディレクトリの親にある `probe/bin/Release/net10.0/Nota.Engine.dll` を使う。

```bash
cargo build --locked --release -p ndms-ffi
out=$(mktemp -d)
python3 tools/abi/smoke.py ../nota target/release/libnota_engine.dylib "$nota_managed_dll" "$out"
```

C クライアントは固定コミットのヘッダーをコンパイルする。C# クライアントは元の `Nota.Engine.dll` をそのまま使う。両者で日本語の WAV パスとトラック名、状態取得、リセット後の古いトラック、楽曲の再生、PCM、エンコーダーの寿命を検査する。PCM は 48 kHz、128 フレームのブロックで生成した 8,192 フレームを固定済みの元版出力とバイト単位で照合する。実際に読み込んだライブラリのパスを記録し、成功した呼出しを `tested.json` に保存する。

## 未実装と未検証を数える

```bash
python3 tools/abi/contract.py \
  --source ../nota --library target/release/libnota_engine.dylib \
  --evidence "$out/tested.json" --output "$out/report.json"
```

監査は元版ヘッダー、C# のネイティブ宣言、動的ライブラリ、実行証拠を照合する。公開関数 1,264 件と構造体 53 件を出力する。終了値 1 は互換性の不足がある有効な監査結果を表す。終了値 2 は入力や検査自体の問題を表す。元版ヘッダーの別 OS・CPU 向け静的レイアウト検査は実クライアントでの試験と区別する。
