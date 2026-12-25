# P04 のオフライン出力を計測する

macOS arm64 上で、元版 Nota と NDMS の Release ビルドを同じ合成バンドルで計測する。Python 3、.NET 10 SDK、Rust が必要。元版は [基準出力の再生成](../reference/README.md) で作った `capture.json` と、そこに記録されたビルドを使う。

ビルドを先に済ませる。NDMS CLI とミックス計測プログラムには同じチェックアウトを使う。`prepare` は空の作業ディレクトリ内で、元版 .NET の呼び出しプログラムと NDMS のミックス計測プログラムをオフラインでビルドする。Cargo の依存パッケージはローカルのキャッシュを使う。

```bash
cargo build --locked --release -p ndms-cli
work=$(mktemp -d)
python3 tools/perf/bench.py prepare "$capture_dir/capture.json" "$work"
```

他のビルドが終わってから計測する。

```bash
python3 tools/perf/bench.py run "$work" target/release/ndms
```

- 全体時間はプロセス起動から終了まで。元版の `ProjectStore` と NDMS の `ndms render` が、それぞれバンドルを開いて PCM ファイルを書き出す。.NET と Rust の起動時間やファイル書き出しの実装差も含む。
- ミックス時間は、バンドルを読み込み、同じ長さを一度処理して先頭に戻した後の 64 回のレンダー呼び出し。バッファの確保、音源の読み込み、PCM ファイルの書き出しは計測の外。元版は .NET からネイティブ ABI を呼び、Rust は `Renderer::process` を直接呼ぶ。

両方とも 48 kHz、ステレオ、128 フレームずつ計 8,192 フレームを処理する。初回値を分けて記録し、その後は毎回順序を入れ替えながら 20 組を計測する。OS のファイルキャッシュは消去しない。各プロセスの PCM を基準と照合し、ピーク位置の差、非有限値、全サンプルの最大絶対差が `1e-6` を超える場合は失敗にする。

`run-*` に PCM、各プロセスのログ、中央値と範囲を含む `report.json` を出す。`--pairs 1` で一連の動作を確認できる。
