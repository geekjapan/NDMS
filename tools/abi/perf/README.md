# P29 の C ABI 性能比較

macOS arm64 で、P01 の Release キャプチャーと NDMS の Release ライブラリを用意する。NDMS 側は同じライブラリとターゲットで採取した ABI の `tested.json` を指定する。準備と計測を分け、並行ビルドとリアルタイム音声テストを済ませてから計測する。

```bash
work=$(mktemp -d)
python3 tools/abi/perf/compare.py prepare \
  --source ../nota --capture "$capture_dir/capture.json" \
  --rust "$release_dir/libnota_engine.dylib" --abi-report "$abi_tested_json" \
  --work "$work"

canonical=$(mktemp -d)
python3 tools/abi/perf/compare.py run "$work" "$canonical" --pairs 20

upstream=$(mktemp -d)
python3 tools/abi/perf/compare.py run "$work" "$upstream" --mode upstream --pairs 5
```

同じ最適化設定のテスト実行ファイルを二つ作り、それぞれ一方のライブラリをリンクする。試行ごとに新しいプロセスを起動し、元版と Rust の順を交互にする。各プロセスのロード先を確認する。基準計測の最初の組は別に記録し、反復の中央値から外す。OS のキャッシュは消去しない。

基準計測では同じ合成 WAV を API で追加し、`nota_engine_get_track_info` を 1 万回呼ぶ。最初のバッチと二度目のバッチを分けて記録する。音声は 48 kHz、128 フレームごとにステレオ 8,192 フレームを直列のオフラインモードで出す。初回の計測にはモード設定、シーク、再生開始、64 ブロックの出力を含む。二回目は準備済みのエンジンでシークから出力までを測る。入力ファイルの追加と PCM ファイルへの書き出しは計測区間の外に置く。どの試行も API の戻り値、実行時のモード、状態取得の件数、PCM 全体を確認する。取得 100 ms・出力 500 ms の絶対上限と、同条件での中央値の悪化 15% を個別に報告する。境界に近い結果や超過を判断するときは負荷が落ち着いた状態で再計測する。

既存試験では固定コミットの `nota_perf.cpp` を一時ディレクトリに展開する。API の成否と非有限サンプルを検査し、同じ直列オフラインモードで `effect-base`、`effect-04`、`mix-1`、`silent-32` を試す。512 フレームでウォームアップし、約 1 秒分を処理する。各試行のピークと時刻を記録し、元の `perf-gate.py --time-suspects` が選ぶ最速値の基準で判定する。Valgrind の命令数、その他のシナリオ、実機出力は未実施。既存シナリオの音声チェックは有限値とピークまでで、基準計測の PCM 完全一致とは範囲が異なる。

各出力先の `report.json` に中央値、範囲、失敗理由、ロード先、バイナリのハッシュを保存する。終了値 1 は実行失敗または性能条件の未達、2 は入力または準備の失敗を表す。
