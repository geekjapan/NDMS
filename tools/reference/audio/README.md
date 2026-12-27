# P15.01 音声取り込みの固定版比較

Python 3.11 以降、FLAC と `libmp3lame` を使える FFmpeg、[固定版のキャプチャ](../README.md)で生成した `capture.json` と元版のネイティブライブラリが必要。元版のコミット、ライブラリの SHA-256 と読み込んだエンジンのバージョンを照合する。

```sh
cargo +1.95.0 build --locked -p ndms-ffi
python3 tools/reference/audio/compare_import.py /path/to/capture.json target/debug/libnota_engine.dylib
```

44.1 kHz モノラルと 48 kHz ステレオで、極性と位置を変えたインパルスを含む 10,001 フレームの WAV、FLAC、Xing タグ付き MP3 を一時ディレクトリに生成する。固定版と Rust 版を別プロセスで読み込み、同じ C ABI でバックグラウンド取り込みを完了し、120 BPM の 0.5 拍にクリップを配置する。

両実装について、チャンネル数、サンプルレート、デコード済みフレーム数、クリップの開始位置と長さ、チャンネル別のピーク位置と極性を確認する。WAV と FLAC は合成元の PCM と全サンプル一致を要求する。MP3 の PCM 差分は診断値として出力する。画面、再生デバイス、タグなし MP3 は対象外。
