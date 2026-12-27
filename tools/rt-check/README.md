# 音声処理を一定周期で比較する

macOS arm64 上で元版 Nota と NDMS の Release ビルドを計測する。両方とも 48 kHz、128 フレーム、ステレオ、1 トラック。既定では同じ合成インパルスを繰り返し処理する。各工程は音声機器を開かずに実行する。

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

`run-*/report.json` に各工程の判定を記録する。個別の `blocks.csv` は計測した全ブロックのデータで、`setup.json` は入力とバイナリの SHA-256 を保持する。各工程は 1 周をウォームアップに使う。既定のモードでは 8,192 フレームごとに巻き戻し、巻き戻し時間をコールバックと別に集計する。

| 判定 | 確認する内容 |
| --- | --- |
| `pcm_status` | 全サンプルを基準 PCM と照合する。差の許容値は `1e-6`。 |
| `process_status` | コールバック内の p99 と最大を記録し、2.13 ms 超過が 0 件であることを確認する。 |
| `schedule_status` | 絶対時刻を基準とする 128 フレーム周期で、次のブロックの開始予定時刻までに完了したかを確認する。待機開始後の遅れ、待機に入る前からの遅れ、開始が間に合ったブロックの終了超過を個別に記録する。 |
| `trace_status` | Rust コールバックと同じスレッドで、挿入対象の libc、pthread、Mach の待機・ファイル関数の呼び出しが 0 件であることを確認する。 |

待機は macOS の単調時計と `mach_wait_until` を使用する。ホスト負荷と OS のスケジューリングは開始時刻に影響する。トレースの観測範囲は [probe.c](probe.c) の関数に限られる。カーネル内の待機、直接システムコール、別スレッド、対象外の関数は計測外。

## 追加ケースを計測する

ケースごとに空の作業ディレクトリを使う。P13 と P18 Utility の単体計測には、キャプチャと同じコミットの Nota ソースが必要。C++ プローブはそのヘッダーでコンパイルし、キャプチャ済みのネイティブライブラリにリンクする。

```bash
p11=$(mktemp -d)
p13=$(mktemp -d)
CARGO_BUILD_JOBS=1 python3 tools/rt-check/bench.py prepare "$capture_dir/capture.json" "$p11" --case p11
CARGO_BUILD_JOBS=1 python3 tools/rt-check/bench.py prepare "$capture_dir/capture.json" "$p13" --case p13 --nota-source "$nota_checkout"
python3 tools/rt-check/bench.py run "$p11" --seconds 2 --trace-seconds 2
python3 tools/rt-check/bench.py run "$p13" --seconds 2 --trace-seconds 2
```

ソースを `git archive` から展開した場合は、準備時に `--ndms-archive-revision` で基点の完全なコミット SHA を指定する。基点に変更を加えた Git ツリーを展開した場合は `--ndms-archive-tree` でそのツリー SHA も記録する。長時間の計測では `--seconds` を省略する。追加ケースの総合判定には、元版と Rust の両方で確保・解放を観測するため `--trace-seconds` が必要。

- **P11** は 32 本のステレオ音源をミックスし、各トラックの信号を 4 基のリターンのいずれかへポストフェーダーで送る。全トラックに固有の位置のインパルスを入れ、ドライ信号と重ねたときの各リターンの寄与を計算値で検証する。周期の残りでは各音源に異なる連続 PCM を流す。準備時間は元版の最終 Main 配線の編集とグラフ公開、Rust の完成したマニフェストからのミキサー構築をそれぞれ計測する。測定範囲は `routing_prepare_scope` に記録する。構築の予算は 20 ms。
- **P12** は `--case p12` で Session シーンを各周期に起動する。2 音が同じ 128 フレーム境界の直前と直後に発音し、周期末までにリリースすることを照合する。Rust では別に 512 個のノートオンと 512 個のノートオフを 1 ブロックに割り当て、位置、音高、ノート ID と発音時のベロシティを検証する。割当の p99 予算は 0.5 ms。元版の割当単体は `NOT RUN` とし、シーン確定を含むコールバック時間は両側で記録する。
- **P13** は固定 Synth の 16 音を同時に保持し、Velocity で入力を 91 に変換する。PCM の発音とリリースを照合し、Velocity のバイパスと 16 音目の除去で出力が変わることを両側で確認する。別の無待機計測では 128 フレーム相当のブロックを 2,048 回処理する。1 ブロックの入力は 16 個のノートオンで、各イベントの位置、音高、識別子、変換後のベロシティを照合する。元版は登録済み Velocity の処理、Rust は Velocity 1 個の MIDI チェーンを計測する。変換の p99 予算は 0.25 ms。
- **P17** は `--case p17-volt` のように、`p17-` に楽器の slug を続ける。15 種類のプリセットに 8 個のノートオンを送り、8 音目を除いた場合に出力が変わることを照合する。ボイス数と発音方式は楽器に従う。元版は楽器選択と状態適用、Rust は保存した状態を読み込む楽器構築を計測する。Mosaic は合成 WAV を 1 ゾーンに読み込み、試料の読み込み完了まで計測する。復元の予算は 2 秒。
- **P18** は `--case p18-utility` で Utility の左チャンネル反転を照合する。全体のコールバックに加え、ミキサーを介さず Utility 1 個が 128 フレームを処理する時間を両側で計測する。増分の p99 予算は 1.5 ms。
- **P25** は `--case p25` で組み込み試験用の固定 Scope Gain パッチを使う。元版と Rust でバイパスの PCM と比べ、両チャンネルが 2 倍になることを確認する。編集の取消時間は `NOT RUN` と記録する。

`captures/validation.json` に準備時の証拠を保存する。タイミング工程は元版 PCM と全サンプルを照合する。無音、クリップ、非有限値、許容差超過またはブロック数の違いがあれば失敗する。追加のトレースでは各実装のコールバックを呼ぶスレッドで、待機、ファイル操作、確保と解放の対象関数を観測する。実機のオーディオ I/O は対象外。

P17 は元版と Rust の 1 周目同士、巻き戻し後の 2 周目同士を照合する。`repeated_cycle.status` は同一波形を再現したかを記録し、計測を始める条件には `cross_engine_status` を使う。巻き戻しで DSP の状態が変わる楽器も、同じ周の出力が許容差内なら計測できる。

P17 の計測前に別プロセスで元版のコールバックを同じ順序で実行する。両実装の計測と同じように 1 周をウォームアップに使い、その後の全ブロックを順に保存する。先頭の 64 ブロックを準備時の元版 2 周目と照合し、`ordered_pcm_reference` に生成ファイルのサイズと SHA-256 を記録する。各計測プロセスは使用分を事前にメモリへ読み込み、タイミングを採ったコールバックの後に、絶対ブロック番号で PCM を照合する。600 秒分の PCM は 230.4 MB。

## P17.01 の全15音源を同じ単音で照合する

元版の `capture.json` と Rust ビルドの `libnota_engine.dylib`、SHA-256 マニフェスト、ソースの Git tree ID を記録したビルド控えを使う。音高36、ベロシティ91のノートをフレーム256で送り、7168で離す。Mosaic は音高36を再生する合成 WAV の1ゾーンを両方に設定する。各音源の種類と保持音をオフライン ABI で読み戻す。

```bash
work=$(mktemp -d)
python3 -B tools/rt-check/single_note.py "$capture_dir/capture.json" \
  "$rust_library" "$rust_sha_manifest" "$rust_tree_receipt" "$work"
```

`single-note.json` にライブラリと入力の SHA-256、各音源の保持開始と終了、PCM の応答範囲を記録する。音声機器なしで48 kHz、128フレームのブロックを8秒間処理し、ノートの有無それぞれのステレオ PCM を保存し、差分も照合する。元版と Rust の最大絶対差の上限は `1e-6`。ノートなしの対照で Rhythm のパターンと Flux の背景音から入力による変化を分ける。Flux はボイス終了後も背景音が残るため、ボイスの終了ブロックと対照のピークを照合する。

## P18 の各エフェクトを1トラックで計測する

`p18-utility` に加え、`--case p18-00` のように組み込み番号を2桁で指定する。`p18-00`–`p18-30` のうち 04 は `p18-utility` を使う。05 はラック、28 はカスタムで、それぞれ P18 の対象外。設定は [P18 のテスト](../../crates/engine/tests/process_benchmark/p18.rs) と共有する。Fusion (29) には自トラックのプリインサート側をキーとして接続する。

```bash
work=$(mktemp -d)
CARGO_BUILD_JOBS=1 python3 tools/rt-check/bench.py prepare "$capture_dir/capture.json" "$work" --case p18-15
python3 tools/rt-check/bench.py run "$work" --seconds 2 --trace-seconds 2
```

48 kHz、120 BPM の合成ステレオ WAV を使う。14 拍（2,625 ブロック）のクリップをループ再生し、トランスポートを進めたまま、周をまたいでエフェクトの状態を保持する。両側の有効時とバイパスで有限かつ非クリップの float PCM を比較する。有効時の申告遅延は両側で完全一致とする。バイパス時は、元版が有効時と同じ設定上の遅延を、Rust が実効遅延 0 を報告することを確認し、両方の値を記録する。バイパス PCM の最初の非ゼロフレームは両側で 1（0 始まり）とし、合成入力に対する実効遅延 0 を確認する。エフェクトの応答は先頭の 512 ブロックを除いた区間で、有効時の申告遅延に合わせたバイパス PCM との差から検証する。Lens (22) は通過 PCM と取り込んだ波形を照合する。クリップの2周目は両実装の先頭64ブロック同士を照合する。同じ実装内で周の間に生じた差も記録する。準備時に照合が失敗したケースはタイミング計測前に停止する。

タイミング工程は P17 と同様、元版から生成した順序付き PCM を事前に読み込んで全サンプルを照合する。600 秒でも基準ファイルはケースあたり 1 個、230.4 MB。コールバック計測中は PCM をファイルに書き出さない。1 トラック全体の処理上限は 2.13 ms。各エフェクト単体の p99 増分上限 1.5 ms は次節の手順で評価する。

## P18 の29種を個別に比較する

キャプチャ済みの `capture.json` と元版のチェックアウトを使う。元版と Rust は初期状態に同じ全パラメータを適用し、48 kHz、120 BPM、4/4 の合成ステレオ入力を処理する。Fusion のキーには直前の入力ブロックを渡す。最初のブロックのキーは無音。

```bash
work=$(mktemp -d)
CARGO_BUILD_JOBS=1 python3 -B tools/rt-check/effects.py "$capture_dir/capture.json" "$nota_checkout" "$work"
```

128 フレーム × 512 ブロックでウォームアップし、その後の 2,048 ブロックでバイパスと有効時の処理時間を測る。全ブロックの PCM の最大差を `1e-6` 以内、申告遅延を完全一致とする。Lens は通過 PCM と取り込んだ波形を照合する。両実装で p99 の増分を 1.5 ms 以内、ブロックの処理期限超過を 0 件とする。Rust の処理スレッドはウォームアップを含めてヒープ確保・解放 0 件を確認する。元版の確保・解放とミキサー全体の処理は計測対象外。

`results.json` に29種の比較結果、個別ディレクトリに元版と Rust の `*-times.csv`、`*.f32le` と設定値を保存する。PCM の左右チャンネルは交互に並び、設定値は元版のパラメータインデックス順。許容差超過や計測の失敗があると終了コードは非ゼロになる。
