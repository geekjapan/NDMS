# 固定版 Nota の C# テストを実行する

macOS arm64 と .NET 10 SDK を使う。P01 で固定版 Nota をビルドしたキャプチャー、同じキャプチャーで使用した元版のマネージド DLL、NDMS の Release ライブラリと対応する ABI 証跡を用意する。

```bash
out=$(mktemp -d)
python3 tools/abi/upstream_managed/run.py \
  --source ../nota --capture "$capture_dir/capture.json" \
  --rust "$ndms_release/libnota_engine.dylib" \
  --abi "$abi_dir/extended.json" --tested "$abi_dir/groups/tested.json" \
  --managed "$original_managed_dir" --output "$out"
```

固定コミットから、保存・履歴・テンポ・録音のうちオフラインで実行できるテストを取り出す。実行するメソッド本体とアサーションは元のまま使う。一部のファイルは、利用できない依存関係を参照する別メソッドと一括実行メソッドをコンパイル対象から外す。元のファイルとコンパイルしたファイルは両方残し、SHA-256 を記録する。パッケージソースを空にして単一ジョブでビルドする。

元版と NDMS は同じテストアセンブリを使い、テストメソッドごとに新しいプロセスと一時ディレクトリで実行する。録音に使うのは内部バス、合成 MIDI、テスト用入力だけ。マイクが必要なテストやデバイスを列挙するテストは未実施として記録する。NDMS 側で元版のライブラリを読み込んだ場合は失敗になる。

`report.json` にアサーション単位の結果、途中終了で到達しなかった件数、未実施のテスト、ロード先を保存する。0 は全条件通過、1 は失敗または未実施あり、2 は入力またはセットアップの失敗。未実施を成功には加えない。
