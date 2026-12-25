# P09 の音声処理を一定周期で比較する

macOS arm64 上で元版 Nota と NDMS の Release ビルドを計測する。両方とも 48 kHz、128 フレーム、ステレオ、1 トラック。同じ合成インパルスを繰り返し処理する。どの工程も音声機器を開かない。

## 準備と実行

Python 3.11 以降、Rust、Xcode Command Line Tools が必要。Cargo の依存パッケージはローカルのキャッシュから解決する。[基準出力の再生成](../reference/README.md) が出力した `capture.json` を使用する。

```bash
work=$(mktemp -d)
python3 tools/rt-check/bench.py prepare "$capture_dir/capture.json" "$work"
python3 tools/rt-check/bench.py run "$work" --seconds 2 --trace-seconds 2
```

10 分ずつ計測するには `--seconds` を省略する。元版、Rust、Rust、元版の順に別プロセスで実行し、途中の失敗も記録する。合計約 40 分かかる。

```bash
python3 tools/rt-check/bench.py run "$work" --trace-seconds 10
```

`--trace-seconds` を指定した場合は、4 工程の後に Rust の追加計測を行う。挿入ライブラリは追加計測の子プロセスだけに適用する。正の対照として、開始前に合成 PCM のファイル読み取りと待機を発生させ、カウンターの応答を確認する。

### Mach の時間制約付きスケジューリング

明示的に指定すると、元版と Rust の両方で、準備とウォームアップを終えた各子プロセスの計測スレッドだけに Mach の時間制約付きポリシーを適用する。周期は 128 フレーム分、計算時間は 1 ms、制約は 2 ms とし、プリエンプト可能として要求する。待機には通常実行と同じ `mach_wait_until` を使い、期限を丸一周期過ぎた処理の連続実行を避けるため、待機前に終了期限を過ぎていたらその工程を失敗として打ち切る。

```bash
python3 tools/rt-check/bench.py run "$work" --scheduler mach-time-constraint --seconds 2 --trace-seconds 2
```

各工程の `policy.json` に要求値、開始・終了時の読み戻し、通常の時分割スケジューリングへの復元結果を記録する。`report.json` の `policy_status` はこの確認の結果で、PCM・処理時間・期限の判定は既存の閾値を使用する。ポリシーを適用または確認できなければ、その工程を失敗として扱う。 [Apple Mach Scheduling](https://developer.apple.com/library/archive/documentation/Darwin/Conceptual/KernelProgramming/scheduler/scheduler.html)

## 結果を確認する

`run-*/report.json` に各工程の判定を記録する。個別の `blocks.csv` は計測した全ブロックのデータで、`setup.json` は入力とバイナリの SHA-256 を保持する。各工程は先頭の 8,192 フレームを一度処理してから計測を始め、以降も 8,192 フレームごとに巻き戻す。巻き戻し時間はコールバックと別に集計する。

| 判定 | 確認する内容 |
| --- | --- |
| `pcm_status` | 全サンプルを基準 PCM と照合する。差の許容値は `1e-6`。 |
| `process_status` | コールバック内の p99 と最大を記録し、2.13 ms 超過が 0 件であることを確認する。 |
| `schedule_status` | 絶対時刻を基準とする 128 フレーム周期で、次のブロックの開始予定時刻までに完了したかを確認する。待機開始後の遅れ、待機に入る前からの遅れ、開始が間に合ったブロックの終了超過を個別に記録する。 |
| `trace_status` | Rust コールバックと同じスレッドで、挿入対象の libc、pthread、Mach の待機・ファイル関数の呼び出しが 0 件であることを確認する。 |

待機は macOS の単調時計と `mach_wait_until` を使用する。ホスト負荷と OS のスケジューリングは開始時刻に影響する。トレースの観測範囲は [probe.c](probe.c) の関数に限られる。カーネル内の待機、直接システムコール、別スレッド、対象外の関数は計測外。
