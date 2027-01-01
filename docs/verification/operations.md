# 300 件の操作試験

[ロードマップ](../roadmap.md) の工程ごとに実操作 10 件を採番した。結果は **PASS 258 件、FAIL 12 件、BLOCKED 22 件、NOT RUN 8 件**。未実施の項目と、環境が足りないために止まった項目は合格数に含めていない。

個別に版を記した行を除き、試験コードは [NDMS 48a12e9](https://github.com/geekjapan/NDMS/commit/48a12e9c058980c9d70cf1e58f5d27ee4ce62294) に固定した。比較先は [Nota ea4778c](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7)。特記のない Rust の試験は Mac arm64 上で合成データを使って実行した。過去の画面確認や長時間計測の対象版と環境は[検証記録](README.md)を参照。

PASS は各行に書いた範囲の動作が確認できたことを示す。FAIL は期待値との差が残るもの、BLOCKED は実機や権限などが必要なもの、NOT RUN は本試験または集計が完了していないもの。各工程の性能、全環境での再現、配布可否は別に判定する。

「試験」から Rust の検査箇所、「照合」から比較に使うツール、「記録」「画面」から操作の記録を開ける。未完の行にあるリンクは、確認済みの部分または再試験の手順を示す。

| 工程 | PASS | FAIL | BLOCKED | NOT RUN |
|---|---:|---:|---:|---:|
| [P01　比較用の元版と失敗を検出できる試験を固定する](#p01) | 10 | 0 | 0 | 0 |
| [P02　既存の .nota を読み取り専用で開く](#p02) | 10 | 0 | 0 | 0 |
| [P03　拍とフレームの対応を一つの時計に集約する](#p03) | 9 | 1 | 0 | 0 |
| [P04　1 トラックを Rust だけでオフライン出力する](#p04) | 10 | 0 | 0 | 0 |
| [P05　編集と取り消しを一つの操作として扱う](#p05) | 10 | 0 | 0 | 0 |
| [P06　別名保存したバンドルを元の Nota で開く](#p06) | 10 | 0 | 0 | 0 |
| [P07　版履歴とクラッシュ復旧を分けて復元する](#p07) | 10 | 0 | 0 | 0 |
| [P08　Rust のデスクトップで曲を開いて編集する](#p08) | 9 | 1 | 0 | 0 |
| [P09　音声スレッドへ安全に処理グラフを渡す](#p09) | 10 | 0 | 0 | 0 |
| [P10　macOS の実機で再生と MIDI 入出力を通す](#p10) | 1 | 0 | 4 | 5 |
| [P11　ミキサーの配線、補償、オートメーションを再現する](#p11) | 10 | 0 | 0 | 0 |
| [P12　MIDI と Session のイベントを正しいフレームに送る](#p12) | 10 | 0 | 0 | 0 |
| [P13　最初の楽器と MIDI エフェクトを登録する](#p13) | 10 | 0 | 0 | 0 |
| [P14　複数入力とテイクを途切れず録音する](#p14) | 9 | 0 | 1 | 0 |
| [P15　音源の取り込み、編集、ワープを再現する](#p15) | 9 | 1 | 0 | 0 |
| [P16　再生と同じ経路でミックスとステムを書き出す](#p16) | 8 | 2 | 0 | 0 |
| [P17　残りの内蔵楽器を識別子ごとに移植する](#p17) | 10 | 0 | 0 | 0 |
| [P18　音声エフェクトの特性と状態をそろえる](#p18) | 10 | 0 | 0 | 0 |
| [P19　ラックと入れ子の参照を復元する](#p19) | 10 | 0 | 0 | 0 |
| [P20　プラグインのスキャン、処理、編集窓を接続する](#p20) | 9 | 1 | 0 | 0 |
| [P21　Arrangement と各クリップエディターを仕上げる](#p21) | 10 | 0 | 0 | 0 |
| [P22　Session、Modular、Mixer を同じ状態に接続する](#p22) | 10 | 0 | 0 | 0 |
| [P23　ブラウザー、プリセット、設定と操作環境を移す](#p23) | 8 | 0 | 1 | 1 |
| [P24　同じ編集操作を MCP から安全に使えるようにする](#p24) | 9 | 1 | 0 | 0 |
| [P25　既存スクリプトとカスタムデバイスを隔離して実行する](#p25) | 10 | 0 | 0 | 0 |
| [P26　スマートフォンからの操作を再現する](#p26) | 5 | 2 | 3 | 0 |
| [P27　支援機能と音声解析モデルを個別に検証する](#p27) | 10 | 0 | 0 | 0 |
| [P28　Windows と Linux で機器と画面の互換性を確認する](#p28) | 2 | 0 | 8 | 0 |
| [P29　既存クライアントと Rust の C ABI を照合する](#p29) | 9 | 1 | 0 | 0 |
| [P30　6 配布対象で復元と切り戻しを確認する](#p30) | 1 | 2 | 5 | 2 |

<a name="p01"></a>

## P01　比較用の元版と失敗を検出できる試験を固定する

[受け入れ条件](../roadmap.md#p01) ・ [Issue #2](https://github.com/geekjapan/NDMS/issues/2)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P01.01 | 基準版で128フレームずつ処理する | PASS | 固定版と Rust 版で 8,192 フレームを処理した。ピークは左 257、右 513 で全サンプルが一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L70) |
| P01.02 | 左の信号を1フレーム遅らせる | PASS | 左のピークを258へ動かすと、比較器は最初の差を左の257フレーム目として報告した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L81) |
| P01.03 | 全出力を無音に置き換える | PASS | 比較器に基準と同じ長さのゼロ列を渡すと、無音を示して終了コード1を返した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L97) |
| P01.04 | 右チャンネルにNaNを1個入れる | PASS | 右の513フレーム目をNaNにすると、比較器はその位置と右チャンネルを報告した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L105) |
| P01.05 | 末尾の128フレームを取り除く | PASS | 比較器は期待65536バイトと実測64512バイトを示して終了コード1を返した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L120) |
| P01.06 | 比較元のコミット値を書き換える | PASS | コミット値を40桁のゼロにすると、比較器は不一致で停止しサンプル比較を未実行と記録した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L135) |
| P01.07 | 別々の作業ディレクトリで比較する | PASS | 同じ入力を置いた別々の一時ディレクトリで比較し、標準出力のレポートがバイト単位で一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L150) |
| P01.08 | サンプル比較を未実行のまま記録する | PASS | 基準資料の検証だけを実行し、基準資料は合格、サンプル比較は未実行とレポートに残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L161) |
| P01.09 | 二つの実行先に同じ旧エンジンを使う | PASS | 実際の旧エンジンを候補に指定した。比較器は実行前に同一性のエラーを返し、終了コードは 1 になった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L187) |
| P01.10 | 書き込めない比較記録先を指定する | PASS | 親の無いパスと入力ファイルを記録先にすると終了コード1となり、入力の各ファイルはバイト単位で一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/check/tests/cli.rs#L209) |

<a name="p02"></a>

## P02　既存の .nota を読み取り専用で開く

[受け入れ条件](../roadmap.md#p02) ・ [Issue #3](https://github.com/geekjapan/NDMS/issues/3)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P02.01 | 基準のsource.notaを開く | PASS | 1トラック、120 BPM、音量0.5を読み取り、原本のファイル一覧と内容は開く前後で一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L62) |
| P02.02 | 形式バージョンの無い最小入力を開く | PASS | 形式バージョンの無い入力はv1として読み込まれ、移行後のv39マニフェストが明示的なv1と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L83) |
| P02.03 | mixerを省いたv20を開く | PASS | v20を読み込むとパン則はbalanceになり、旧版フラグはtrueになった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L162) |
| P02.04 | mixerを明記したv20を開く | PASS | stereoと旧版フラグfalseと追加項目を指定し、読み込み後もmixer全体が入力と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L162) |
| P02.05 | v33の段差テンポを読み込む | PASS | 移行後のテンポ列に拍0の100と拍4の100、140がその順で残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L178) |
| P02.06 | 編集中に未対応のv40を開く | PASS | 読み込みAPIはv40を未対応として返した。デスクトップの開く操作でもエラーとなり、編集中の曲が残った。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L513)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L3160) |
| P02.07 | 未知キーと旧形式のセクションを読む | PASS | 未知キー内の値7と側ファイルのIntroを参照でき、セクション内の追加項目と原本も保持された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L323) |
| P02.08 | 参照先の音源がない曲を開く | PASS | 読み込みの警告は最初のトラックのクリップにある参照位置と欠損したWAV名を特定した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L372) |
| P02.09 | バンドル外を指すリンクを参照する | PASS | バンドル外のWAVと外部ディレクトリを経由する参照を拒否し、外部WAVのバイト列は変わらなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L439) |
| P02.10 | 破損JSONのある複製を開く | PASS | デスクトップの開く操作が失敗し、元の曲と編集後の音量を保持した。やり直しで編集後のパンに戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L3160) |

<a name="p03"></a>

## P03　拍とフレームの対応を一つの時計に集約する

[受け入れ条件](../roadmap.md#p03) ・ [Issue #4](https://github.com/geekjapan/NDMS/issues/4)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P03.01 | 小節2で拍子を4拍子から7拍子に変える | PASS | 4分の4から8分の7に変わるマップで、小節2は拍8、小節4は拍15から始まった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L16) |
| P03.02 | 拍7.999と8の拍子を照会する | PASS | 拍7.999では小節1の4拍子、拍8では小節2の7拍子を返した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L16) |
| P03.03 | 拍11を最寄りの小節頭に吸着する | PASS | 8分の7に切り替わった区間で拍11を照会し、次の小節頭である拍11.5を得た。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L16) |
| P03.04 | 停止中にテンポを変更して拍位置を見る | FAIL | 8f045fbb の Linux x86_64 試験で、テンポレーンのない停止状態のまま 120 BPM から 150 BPM に変更した。再生位置は 3.625 秒を保持し、計算上の拍位置は 7.25 から 9.0625、画面の拍欄の表示文字列は 8.25 から 10.06 になった。ルーラーも変更後の位置に対応した。旧版の停止時試験では拍とルーラー位置を保持したが、この版では拍維持の原条件は未達。 | [停止時テンポ変更の試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/apps/desktop/src/arrangement/timeline_input_tests.rs#L219)・[旧版の停止時試験コード](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/arrangement/timeline_input_tests.rs#L193) |
| P03.05 | v33の曲線付きテンポを200小節で照合する | PASS | v33の通常曲線を移行し、小節0から200までの開始時刻は旧曲線の計算値との差がすべて1 ms未満だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/v33.rs#L132) |
| P03.06 | 同一拍にテンポの到着値と出発値を置く | PASS | 拍4の直前と到着値は100 BPMで、拍4と直後は140 BPMだった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L82) |
| P03.07 | イベント付きの区間を100周ループする | PASS | 3種のサンプルレートで各周の開始と内部と最終フレームのイベントを各1回受け取り、範囲外の発火はなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L240) |
| P03.08 | 録音カウントインの途中で停止する | PASS | 録音付きカウントイン中に停止すると、予定時刻を過ぎても停止状態が続きクリックも発生しなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L370) |
| P03.09 | 無効な拍子マーカーでマップを更新する | PASS | 分母ゼロや同じ小節の重複など6種類を拒否し、有効なマップの小節4は拍15のままだった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L35) |
| P03.10 | 64と512フレームで同じ区間を処理する | PASS | 3種のサンプルレートで、64と512フレーム処理の全イベントの種類とフレーム位置が期待列に一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/transport/tests/p03.rs#L240) |

<a name="p04"></a>

## P04　1 トラックを Rust だけでオフライン出力する

[受け入れ条件](../roadmap.md#p04) ・ [Issue #5](https://github.com/geekjapan/NDMS/issues/5)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P04.01 | 基準の1トラックをオフライン出力する | PASS | 基準PCMとの全8192フレームの絶対差は10⁻⁶以下で、ピークは左257と右513だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L66) |
| P04.02 | ブロック長を64と128と512に変える | PASS | 3種類すべてで8192フレームを出力し、左右のピーク位置はそれぞれ257と513だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L66) |
| P04.03 | 音声トラックの音量をゼロにする | PASS | 単一トラックのフェーダーをゼロにし、タップには信号がある状態で出力バッファの全フレームがゼロだった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/streaming.rs#L505)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L122) |
| P04.04 | パンを左端まで振って出力する | PASS | Balance と Stereo の両方でパンを左端にし、8,192 フレームの両チャンネルを元版とバイト単位で照合した。右は全区間無音だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L152) |
| P04.05 | 旧版balanceの中央ゲインで出力する | PASS | v16の省略設定から旧版balanceを適用し、中央パンの左右を含む8192フレームが元版基準PCMに一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L92) |
| P04.06 | クリップを1拍遅らせて32768フレーム出力する | PASS | 48 kHzと120 BPMで先頭24000フレームが無音となり、左右のピークは24257と24513だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L173) |
| P04.07 | 音源の終端をまたいで出力する | PASS | 3種類のブロックで処理し、書き込み先がNaNで初期化されていても終端4800フレーム以降は全てゼロだった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L66) |
| P04.08 | 無効にしたクリップの位置と無音を確認する | PASS | クリップを無効にすると音は止まり、トリム後の開始位置と終端は維持された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L138) |
| P04.09 | 未対応処理を含む曲の出力を試みる | PASS | 出力準備は未知のエフェクト番号99と未対応プラグインの識別子を示して失敗した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/insert_effects.rs#L203)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L289) |
| P04.10 | 旧エンジンの探索経路を外して出力する | PASS | 旧ライブラリの探索先を指定せず、64、128、512 フレーム単位で起動した。依存関係と基準信号の検査に合格した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/cli/tests/cli.rs#L52) |

<a name="p05"></a>

## P05　編集と取り消しを一つの操作として扱う

[受け入れ条件](../roadmap.md#p05) ・ [Issue #6](https://github.com/geekjapan/NDMS/issues/6)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P05.01 | 100回更新したドラッグを一度で戻す | PASS | ヘッドレスeguiで100回ポインターを動かして確定し、1回のUndoで元のノート位置と音程に戻った。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L3676)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L83) |
| P05.02 | 変更のない値を再確定する | PASS | パンやテンポとクリップ位置を同じ値で確定し、編集の版番号は変わらずUndoは追加されなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L123) |
| P05.03 | ドラッグ移動の途中でキャンセルする | PASS | ヘッドレスeguiでEscapeを押すとプレビューが消えてノート表示が元の位置に戻り、別名保存後も元のノートを保持した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L3676)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L157) |
| P05.04 | Undo後に別の編集を確定する | PASS | パンを戻した後に別のパン値を確定すると、以前のRedoは適用できず、新しい値が残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L201) |
| P05.05 | 一括操作の途中で不正な対象を指定する | PASS | 存在しないトラックの削除を混ぜるとノートと音量の変更も戻り、従来のRedoでパン値を再適用できた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L226) |
| P05.06 | 129回の編集を順に取り消す | PASS | トラック名の変更129回のうち直近128回だけを取り消せた。次のUndoは履歴なしを返した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L255) |
| P05.07 | 曲を切り替えて待機中の操作を送る | PASS | 曲を入れ替えた後に旧ノートの編集とプレビュー確定を拒否し、新しい曲のマニフェストと版番号は変わらなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L286) |
| P05.08 | トラックの並べ替え後に送信先と選択を見る | PASS | 順序を入れ替えた後も同じクリップが開き、出力の宛先と選択が保持された。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L427)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/arrangement/timeline_input_tests.rs#L225) |
| P05.09 | リンクしたクリップを個別化して編集する | PASS | 個別化したクリップのノート位置と式を変えても、同じトラックと別トラックにある元のリンク群は変わらなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L487) |
| P05.10 | 式付きMIDIノートを複製して取り消す | PASS | 複製に別の識別子を割り当て、Undo後は元のノートの式と識別子だけが残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/p05.rs#L540) |

<a name="p06"></a>

## P06　別名保存したバンドルを元の Nota で開く

[受け入れ条件](../roadmap.md#p06) ・ [Issue #7](https://github.com/geekjapan/NDMS/issues/7)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P06.01 | 基準バンドルを別名保存して元のNotaで開く | PASS | adc2cde で日本語名の試験曲を別名保存した。固定版の ProjectStore で開き、ピークは左 257、右 513 で基準 PCM と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L56) |
| P06.02 | 同一内容の音源を複数のクリップで使う | PASS | 同じWAVを別名と同名で参照して保存し、複製内の3参照が同じ内容名を指し、WAVの内容も一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L80) |
| P06.03 | 旧形式のサンプル名を別名保存で正規化する | PASS | 複製でsample-13.wavの参照が内容名に変わり、原本のマニフェストは変化せず新名のファイルも作られなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L101) |
| P06.04 | UID付きの曲を別名で保存する | PASS | 明示したUIDと初回保存で生成されたUIDの両方が、それぞれ別名保存先でも同じ値だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L123) |
| P06.05 | 未導入プラグインのある曲を別名保存する | PASS | 未導入の識別子を持つ機器の状態バイトが新旧両パスで一致し、通常と未知項目の参照が有効だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L151) |
| P06.06 | Unicodeと空白のある保存先で開き直す | PASS | 音の スケッチ.notaに別名保存して読み直し、名前を正規化した音源をそのバンドル内で解決できた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L192) |
| P06.07 | 素材の保存中に容量不足を起こす | PASS | adc2cde で試験ボリュームを満杯にして書き込んだ。原本と既存の別名保存先を保持し、書きかけの複製は残らなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L228)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L255) |
| P06.08 | 別の曲が存在する保存先を選ぶ | PASS | 別の曲が入った保存先は衝突エラーで拒否され、既存のマニフェストは同じバイト列のままだった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L255) |
| P06.09 | スクリプトと添付素材を含む複製を保存する | PASS | 実行時に例外を出す本文をデータとして別名保存し、本文と添付テキストとカスタム素材のバイト列を保持した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L301) |
| P06.10 | 未知キーを持つ要素を並べ替えて保存する | PASS | クリップを入れ替えても未知の値7と8は元のクリップに残り、区別できなくした機器の並べ替えは保存を拒否した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L341)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L433) |

<a name="p07"></a>

## P07　版履歴とクラッシュ復旧を分けて復元する

[受け入れ条件](../roadmap.md#p07) ・ [Issue #8](https://github.com/geekjapan/NDMS/issues/8)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P07.01 | Aを親としてBとCへ分岐し再生する | PASS | BとCの親がAであることを履歴から確認し、各版を取り出したCLI出力は512フレームすべてが各版の期待値に一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/cli/tests/p07_recovery.rs#L36) |
| P07.02 | 内容の変更なしで版を保存する | PASS | 変更なしで再保存して履歴の全出力が一致した。メモを付けた場合も既存の版のメモだけが変わった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/cli/tests/p07_recovery.rs#L36) |
| P07.03 | 過去版だけの音源を最新保存後に再生する | PASS | Cを保存したバンドルからAとBを取り出し、旧版だけの素材のピーク位置と値を含む全PCMが一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/cli/tests/p07_recovery.rs#L36) |
| P07.04 | 破損した履歴索引を持つ複製を開く | PASS | デスクトップは履歴の異常を通知した。CLIでも破損を報告し、現行版と過去版の音源のバイト列は変化しなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L102)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/cli/tests/p07_recovery.rs#L36) |
| P07.05 | 自動保存後にプロセスを終了し再起動する | PASS | 30167 msで自動保存した子プロセスを強制終了し、再起動で音量0.25の復元候補が出た。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L320) |
| P07.06 | 無変更で別名保存して復旧先を確かめる | PASS | マニフェストが同じ複製を別名保存し、再起動で表示された復元候補は新しい保存先を指した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L126) |
| P07.07 | 正常終了後に起動し直して候補を確認する | PASS | デスクトップの終了処理後に再初期化すると、古い復元候補も復元ダイアログも出なかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L126)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/cli/tests/p07_recovery.rs#L153) |
| P07.08 | マニフェストの確定前後でプロセスを止める | PASS | 確定前は元の曲だけが開き、公開後は新しい曲が開いた。作業コピーでもテンポ、履歴、付随ファイルの世代が揃った。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/storage/src/tests.rs#L942)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/history/src/working_copy/tests.rs#L129) |
| P07.09 | 付随ファイルを保存できない状態で保存する | PASS | スクリプトの保存先をディレクトリで塞ぐとエラーが出て、最後の正常版のマニフェストと履歴が残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L240) |
| P07.10 | スクリプト付きの曲を復旧して実行を試す | PASS | 復旧した本文は改行も含めて一致し、新たに承認するまで実行と監視開始の両方が拒否された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L285) |

<a name="p08"></a>

## P08　Rust のデスクトップで曲を開いて編集する

[受け入れ条件](../roadmap.md#p08) ・ [Issue #9](https://github.com/geekjapan/NDMS/issues/9)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P08.01 | 曲の音量を変えて別名保存する | PASS | 画面からゲインを変更した。別名保存後の再読込でも表示値と曲の値が一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L679) |
| P08.02 | 起動時に最近使った曲を開く | PASS | 起動時の最近使った曲から指定した曲を開いた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L732) |
| P08.03 | 未保存の終了要求をキャンセルする | PASS | 終了確認をキャンセルすると、未保存のゲインと編集位置がそのまま残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L762) |
| P08.04 | 日本語 IME でトラック名を変える | PASS | Linux の X11 で Mozc を使い、日本語のトラック名を確定した。変換中の文字がショートカットに渡らないことも確認した。 | [記録](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/docs/verification/linux.md) |
| P08.05 | キーボードだけで曲を開いて保存する | PASS | キーだけで最近使った曲を開き、ファイルメニューから別名保存した。保存先の選択はテスト用のパスを渡した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/workspace_ui/project_keyboard_tests.rs#L118)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/workspace_ui/project_keyboard_tests.rs#L226) |
| P08.06 | スクリーンリーダーで音量を読む | FAIL | 8f045fbb の Linux X11 で、アレンジの音量スライダーの内部倍率 1.5 と 1.25 に対し、Orca の発話用文字列はそれぞれ 2 と 1 だった。元の倍率を正確に伝える条件は未達。旧版で 0.75 を読み上げたチャンネルのゲイン入力欄は別の操作欄。 | [音量スライダーの実装](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/apps/desktop/src/arrangement/header_mix.rs#L93)・[旧版のゲイン入力欄の記録](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/docs/verification/linux.md) |
| P08.07 | 二倍表示の別画面へ移して選択する | PASS | Linux arm64 の Wayland で 1,520 × 1,000 の出力から 3,040 × 2,000 の出力へ同じ窓を移した。選択色が保たれ、2 倍表示でトラックとクリップを順にクリックするとインスペクターと選択色が切り替わった。仮想出力での測定。 | [画面](linux.md#2-台の仮想出力で表示倍率を切り替える) |
| P08.08 | 複数ウィンドウで履歴と再生位置を共有する | PASS | 独立した egui の画面 3 枚を使い、Mixer と Piano Roll の編集、別の画面からの Undo と Redo、シークと無音再生中の位置を照合した。OS のウィンドウ管理は含まない。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/workspace_ui/detached_window_tests.rs#L235)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/workspace_ui/detached_window_tests.rs#L375)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/workspace_ui/detached_window_tests.rs#L328) |
| P08.09 | 異常終了した試験コピーを復旧または破棄する | PASS | 自動保存後に子プロセスを終了させ、再起動で復旧候補を確認した。破棄も次回起動に反映され、両方のバンドルが残った。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L320)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L877) |
| P08.10 | 未対応の音源を含む曲を開く | PASS | 未対応の音源を含む曲を開くと問題を表示し、再生を開始しなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L812) |

<a name="p09"></a>

## P09　音声スレッドへ安全に処理グラフを渡す

[受け入れ条件](../roadmap.md#p09) ・ [Issue #10](https://github.com/geekjapan/NDMS/issues/10)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P09.01 | 再生中にグラフを千回交換する | PASS | 再生位置を進めながら千世代を適用した。別試験で処理途中に公開してもブロック末尾まで当初の世代を使った。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/exchange.rs#L1454)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/exchange.rs#L1149) |
| P09.02 | 音量変更を連続投入して最後の値を読む | PASS | 同じトラックへ音量を続けて送り、別の接続で最後の音量を読み戻した。音声の試験でも後の値が有効になった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/remote/tests/loopback.rs#L238)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/playback/remote.rs#L130) |
| P09.03 | MIDI 入力キューを満杯にする | PASS | 保持音の解放を満杯の入力キューで拒否し、破棄した入力を数えた。次の音声処理で保持音は無音になった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/playback/remote.rs#L314) |
| P09.04 | 発音中のトラックを外して旧グラフを回収する | PASS | 発音中のトラックを除外した。古いグラフと処理ワーカーは音声コールバックから戻った後に回収された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/exchange.rs#L1294) |
| P09.05 | レンダー中に停止してからデバイスを閉じる | PASS | 模擬デバイスのコールバック実行中に停止を指示した。処理が終わってから出力先が閉じられた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/exchange.rs#L1395) |
| P09.06 | 処理バッファを 64 から 512 に変える | PASS | 同じ出力コールバックに 64、128、512 フレームを順に渡し、全出力が埋まり報告サイズが一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/io/src/lib.rs#L953) |
| P09.07 | 非有限値が外部出力に出ないことを調べる | PASS | ミキサーに無限大を含む入力を渡すと出力は無音になった。出力の変換処理でも非数と無限大が無音に置き換わった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L502)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/io/src/lib.rs#L930) |
| P09.08 | 音声処理中の確保と解放を数える | PASS | グラフを交換しながら処理する音声スレッドでメモリ操作を計数し、確保と解放がともにゼロだった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/exchange.rs#L1454) |
| P09.09 | 音声処理中の待ちとファイル操作を数える | PASS | 48 kHz、128 フレームで Rust 側を別に 10 秒（3,750 ブロック）追跡した。検出器の正の対照が反応し、音声処理中の監視対象の待機とファイル操作はともに 0 回だった。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/rt-check/native.rs) |
| P09.10 | 逐次と並列の出力を比較する | PASS | 同じ曲の Main と Cue の PCM が逐次処理と一致し、別スレッドの二つのワーカーが処理を完了した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/parallel.rs#L98) |

<a name="p10"></a>

## P10　macOS の実機で再生と MIDI 入出力を通す

[受け入れ条件](../roadmap.md#p10) ・ [Issue #11](https://github.com/geekjapan/NDMS/issues/11)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P10.01 | Mac の専用ループバックで左右を確かめる | BLOCKED | ソフトウェアの出力配線で左右順を確認した。専用ループバックによる実機信号の送受信は今回の検証範囲にない。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/io/src/lib.rs#L919) |
| P10.02 | 機器と同じ二種類のレートで素材を再生する | NOT RUN | 準備済みレンダーと出力のレート不一致を拒否した。実機で二種類のレートと再生時間を計測した結果はない。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/io/src/lib.rs#L939) |
| P10.03 | 物理出力の三番と四番だけに送る | BLOCKED | 四チャンネルの試験配列で三番と四番だけに信号を送れた。物理端子で他の出力が無音になる確認は実施できていない。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/io/src/lib.rs#L919) |
| P10.04 | マイク権限を拒否して出力を続ける | NOT RUN | マイク権限を拒否した状態で再生し、出力の継続と入力不可の表示を確認した記録がない。 | — |
| P10.05 | 再生中に出力先を切断する | NOT RUN | 再生中の物理接続を切り、クラッシュせず停止または代替出力先を案内するところまで確認した記録がない。 | — |
| P10.06 | 再接続してストリームの二重起動を防ぐ | NOT RUN | 実機で出力先を再接続して再生し、開いているストリームが一つであることを確認していない。 | — |
| P10.07 | MIDI 入出力の順序とチャンネルを確かめる | PASS | 専用の仮想 CoreMIDI ポートを使い、16 チャンネルでノートオン、CC、ノートオフの順序と値を照合した。バッファーあふれと切断も確認した。物理端子は対象外。 | [試験](https://github.com/geekjapan/NDMS/blob/cf6caa82b676dde18e19a697e85ff2747b601d53/crates/io/src/midi/core_midi/virtual_loopback.rs#L81) |
| P10.08 | 鍵盤のノート保持中に MIDI 機器を外す | BLOCKED | ノート保持中に合成ポートを削除し、再接続時に保持音のノートオフを確認した。実機を外す検証は実施できていない。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/external_midi/synthetic.rs#L609) |
| P10.09 | 割り当てたゲームパッドを押したまま外す | BLOCKED | 合成ゲームパッドの停止処理で機器情報を消去した。実機を割り当てて押したまま外す検証は実施できていない。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/gamepad/tests.rs#L54) |
| P10.10 | 実機で 10 分間編集しながら再生する | NOT RUN | ソフトウェアでは曲を再生しながらグラフを千回交換した。実機の10 分間の欠落数と期限超過数は未計測。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/exchange.rs#L1454) |

<a name="p11"></a>

## P11　ミキサーの配線、補償、オートメーションを再現する

[受け入れ条件](../roadmap.md#p11) ・ [Issue #12](https://github.com/geekjapan/NDMS/issues/12)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P11.01 | 片側に 128 フレームの遅延を入れる | PASS | 二経路の一方に 128 フレームの遅延を加え、補償後の左右のピークがともにフレーム 128 にそろった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L205) |
| P11.02 | リターンとグループを重ねて送る | PASS | 送信元をグループとリターンへ分け、合流後の左右の振幅を各経路を一度ずつ足した期待値と照合した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L85) |
| P11.03 | フェーダーを下げてプリ送信を確認する | PASS | フェーダーをゼロにした曲を処理し、左のプリ送信だけに信号が残り、右のポスト送信は無音だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L194) |
| P11.04 | Cue だけに信号を送る | PASS | Cue に送った信号が設定どおりの振幅で現れ、Main が無音であることを両出力のサンプル値で確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L150) |
| P11.05 | 明示 Main 宛先を解除する | PASS | 試験曲の Main 宛先をなしに変更すると Main は無音で Cue に元の信号が残り、意図しないマスター直送はなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L138)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L361) |
| P11.06 | 循環配線を拒否して直前のグラフを保つ | PASS | 循環を含む編集が拒否され、直前の構成が保たれた。循環のあるミキサー準備に失敗した後も旧構成の出力が一致した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/typed_edits.rs#L320)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L348) |
| P11.07 | エフェクトを並べ替えて曲線の対象を保つ | PASS | ヘッドレスの編集画面で曲線を設定してエフェクトを移動した。曲線が移動した機器の識別子を指し続けた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor.rs#L1498) |
| P11.08 | 記録中の手動上書きから曲線に戻す | PASS | 音量を手動で上書きして曲線に値を記録し、復帰時の出力が現在のフレームにある値に一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L365) |
| P11.09 | 同じ信号を CV とサイドチェーンへ送る | PASS | 同じキーを送り 64 と 128 フレーム単位で処理し、信号が変化する時刻を元版と照合した。圧縮開始は 96、CV の変化は 176〜623。ミュート時にはプリの圧縮だけが残り、ポストでは無信号の出力と一致した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/routing/cv_sidechain.py)・[試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/modulation.rs#L164)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mixer/tests/mixing.rs#L295) |
| P11.10 | ゼロと四ワーカーで同じ曲を再生する | PASS | オフライン処理の並列ワーカーを 0 と 4 に変え、同じ曲の PCM がビット単位で一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/parallel.rs#L152) |

<a name="p12"></a>

## P12　MIDI と Session のイベントを正しいフレームに送る

[受け入れ条件](../roadmap.md#p12) ・ [Issue #13](https://github.com/geekjapan/NDMS/issues/13)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P12.01 | 隣接ブロックの末尾と先頭で一度ずつ発火する | PASS | 64 フレーム処理の末尾 63 と次の先頭 0 で、CC とノートオフが内蔵音源とホストの両経路に 1 回ずつ届いた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/src/release_diagnostics.rs#L315) |
| P12.02 | 次の小節直前にシーンを取り消す | PASS | 小節境界の 1 フレーム前に取り消すと、再生中のクリップとテンポを維持し、次の Follow も発火しなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/session_cancel.rs#L9) |
| P12.03 | 続けて予約した二つのシーンを確定する | PASS | 同じ小節境界に二つのシーンを予約し、後の指定だけがテンポとクリップの起動に反映された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi/src/tests.rs#L236) |
| P12.04 | 再生中に Arrangement へ戻す | PASS | 再生中に戻すと Session の音が解放され、再生位置に対応する Arrangement のノートと音声を確認した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi/src/tests.rs#L236)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/renderer.rs#L479) |
| P12.05 | ループ終端のノートオフで発音を終える | PASS | ループ終端で前周の識別子を持つノートオフを出し、次周の発音が新しい識別子で始まることを確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi/src/tests.rs#L53) |
| P12.06 | クリップ前の CC を最初のノートに適用する | PASS | クリップの先頭より前に定義したサステインが、先頭フレームの発音イベントより先に値 127 で出た。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi/src/tests.rs#L139) |
| P12.07 | 同音高のノートに別々のベンドを付ける | PASS | 同音高の二つのノートを同じ時刻に発音し、逆方向のベンドがそれぞれ固有のノート識別子を持つことを確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi/src/tests.rs#L139) |
| P12.08 | 出力役割を別のポートに切り替える | PASS | 接続済みの模擬ポート間で役割を変更した。保持音を旧出力で解除し、新しい宛先だけが後続のイベントを受けた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/external_midi/synthetic.rs#L655) |
| P12.09 | アーティキュレーションを変えて元版と照合する | PASS | 固定版の C++ の配送処理と Rust のホスト楽器入力で 4 条件の切替イベント計 46 件がフレーム、順序、内容まで一致した。1 音を変更すると CC58 の位置が 39,360 から 15,360 へ移動した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/articulation/run.sh)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/src/release_diagnostics/articulation.rs#L878) |
| P12.10 | 再生中に曲を切り替え旧イベントを遮断する | PASS | 再生中に旧プロジェクト宛ての入力を予約してから曲を切り替えた。旧ノートと CC は届かず、新規入力は届いた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/live_midi.rs#L85) |

<a name="p13"></a>

## P13　最初の楽器と MIDI エフェクトを登録する

[受け入れ条件](../roadmap.md#p13) ・ [Issue #14](https://github.com/geekjapan/NDMS/issues/14)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P13.01 | Velocity の各モードに全入力を渡す | PASS | 三つのモードと三つの乱数方向で入力 1〜127 を処理し、整数列が保存済みの元版出力と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi-effects/tests/behavior.rs#L126) |
| P13.02 | 同じシードで Random を再起動する | PASS | 乱数の種を 41 に固定し、リセット前後で同じ入力を処理して元版の同一イベント列と照合した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi-effects/tests/behavior.rs#L168) |
| P13.03 | バイパス中にノートオフの宛先を保つ | PASS | Velocity をバイパスしてノートオフを流し、フレーム、トラック、役割、チャンネルを含むイベント全体が一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi-effects/tests/behavior.rs#L126) |
| P13.04 | 出力上限を超えた後の乱数を確認する | PASS | 127 音を出力上限 2 で処理して書き出しが二回に収まり、次の音の乱数を反映した出力が元版と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi-effects/tests/behavior.rs#L126) |
| P13.05 | Arp の周期途中で再生位置を変更する | PASS | Arp の処理位置を 9000 フレームに変更し、次のノートオンが元版と同じフレーム 12000 に出た。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi-effects/tests/behavior.rs#L238) |
| P13.06 | Chord と Scale の順序を変えてつなぐ | PASS | 二通りの順で同じノートを処理し、発音と消音のノート集合がそれぞれ元版のイベント列に一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/midi-effects/tests/behavior.rs#L219) |
| P13.07 | Length で短くした音を停止する | PASS | Length で短縮した音を停止し、対象の MIDI 出力が 1 回だけ解放された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/external_midi/synthetic.rs#L548) |
| P13.08 | Synth の固定単音を元版と比較する | PASS | 単音がフレーム 17 で始まり、包絡中の最大サンプル誤差は百万分の一以下で、無音に戻る区間も元版と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/p13.rs#L130) |
| P13.09 | Sampler に基準素材を入れて範囲を確認する | PASS | 基準のインパルス素材を指定範囲で再生し、先頭と終端を含む全サンプルを元版の波形と照合した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/p13.rs#L151) |
| P13.10 | 旧形式の設定を再保存して八登録を復元する | PASS | v23 を別名保存して開き直した。8 登録のパラメーターと処理後の信号が一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/legacy_p13_bundle.rs#L16) |

<a name="p14"></a>

## P14　複数入力とテイクを途切れず録音する

[受け入れ条件](../roadmap.md#p14) ・ [Issue #15](https://github.com/geekjapan/NDMS/issues/15)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P14.01 | 校正した物理ループバックで二入力を録る | BLOCKED | 合成入力で設定上の往復遅延を補正した。校正済みの物理二入力で誤差が校正幅に一フレーム加えた範囲内かは未測定。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/record/capture.rs#L1376) |
| P14.02 | 内部バスを物理入力と同時に録音する | PASS | 合成した物理入力だけに七フレームの往復補正を適用し、同時録音した内部バスのインパルス位置は変わらなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/record/capture.rs#L1376) |
| P14.03 | 128 フレームの録音欠損を無音で補う | PASS | キューを満杯にして 128 フレームの欠損を報告し、時刻差の二フレームとともに無音補填された波形を確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/recording/tests/recording.rs#L160) |
| P14.04 | ループで録った三本のテイクを切り替える | PASS | ループ録音で作った 3 本を切り替え、選んだテイクの音が出た。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/record/capture.rs#L1664) |
| P14.05 | MIDI の Overdub と Replace を比べる | PASS | ループをまたぐ入力を両版へ送り、元の 5 音、折返し後の 8 音、停止後の重ね録り 9 音と置換 7 音で位置、長さ、音高、強さが一致した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/recording/loop_midi_parity.py)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/recording/tests/recording.rs#L332) |
| P14.06 | Session スロットを順に録って区間を残す | PASS | 二つのスロットを開始と停止の順に録り、Arrangement に残った二区間の先頭と終端をフレームで照合した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/recording/tests/recording.rs#L407) |
| P14.07 | カウントインの途中で録音を止める | PASS | カウントインの途中で停止し、空のテイクが確定しないことを確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/recording/capture.rs#L418) |
| P14.08 | 録り直して直前のテイクだけを取り消す | PASS | 録音をやり直すときに現在の試行だけが置き換わり、確定したループテイクは保持された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/recording/capture.rs#L488) |
| P14.09 | 試験先の容量を制限して既存テイクを守る | PASS | 子プロセスで出力ファイルの上限を設定した。録音で入出力エラーが返り、確定済みの曲と波形を再読込できた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/recording/tests/recording.rs#L482) |
| P14.10 | 録音停止直後に保存して開き直す | PASS | 録音停止直後に保存して開き直した。音声の末尾と MIDI のリリースが残り、保持音はなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/recording/capture.rs#L571) |

<a name="p15"></a>

## P15　音源の取り込み、編集、ワープを再現する

[受け入れ条件](../roadmap.md#p15) ・ [Issue #16](https://github.com/geekjapan/NDMS/issues/16)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P15.01 | WAV、FLAC、MP3 の合成信号を開く | PASS | 44.1 kHz モノと 48 kHz ステレオの 3 形式各 10,001 フレームを固定版と比べた。拍長とマーカーが一致し、PCM は WAV・FLAC が完全一致、MP3 の最大差は 4.36 × 10⁻⁵ 未満。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/audio/compare_import.py)・[試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/media/tests/audio.rs#L368)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/import/tests/import.rs#L18) |
| P15.02 | 長い音声素材の末尾へ移動する | PASS | 長い WAV の末尾付近をページ単位で再生できた。別のシーク試験では非同期先読みが進み、音声コールバックでの同期読込は増えなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/streaming.rs#L333)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/streaming.rs#L281)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/streaming.rs#L99) |
| P15.03 | トリム後に音声素材を反転する | PASS | C ABI でワープ範囲をトリムして反転した。別の反転試験で元の範囲の両端を参照していることをサンプル値で照合した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/clips/arrangement.rs#L1041)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/clip/tests/playback.rs#L18) |
| P15.04 | ADSR の各カーブを変更して保存する | PASS | ヘッドレスの編集画面から全カーブを変更した。別名保存後の描画は全サンプルが一致し、原本 WAV のバイト列も一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L2921) |
| P15.05 | 全ワープモードでマーカーを動かす | PASS | ヘッドレスの編集画面で全6モードを操作した。尺とピーク位置は伸縮5モードと RePitch の個別試験で固定版の基準に収まった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor/warp.rs#L281)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/clip/tests/stretch.rs#L75)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/clip/tests/playback.rs#L185) |
| P15.06 | 異なる素材レートを混ぜて96 kHzで再生する | PASS | 44.1 kHz と48 kHz の素材を同じ曲に置き、48 kHz と96 kHz の両出力で各クリップの終端を照合した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/streaming.rs#L99) |
| P15.07 | キャッシュを消して素材を開き直す | PASS | 波形キャッシュを削除して同じ素材を再取り込みするとキャッシュが再生成され、次の読込で再利用された。原本のバイト列は一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/import/tests/import.rs#L88) |
| P15.08 | 欠損した素材を別フォルダから再リンクする | PASS | 別の場所の素材から PCM の一致する二つの欠損参照だけを復元し、別の素材や対象外のフィールドは変化しなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/typed_edits.rs#L711) |
| P15.09 | 同じ WAV を続けて取り込む | PASS | 同じ WAV を続けて取り込むと同じ波形キャッシュを使った。同一 PCM の別形式を使った試験でも保存済みの WAV を再利用した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/import/tests/import.rs#L254)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/import/tests/import.rs#L88) |
| P15.10 | 破損音声と複数トラック MIDI を開く | FAIL | 合成 SMF 3件を NDMS 8f045fbb（Linux x86_64）と固定 Nota（Mac arm64）で照合し、両版とも音高・開始・長さ・件数が入力と一致し、保存・再読込でも維持された。同時刻ノートの並びは一部異なるが多重集合は一致した。元チャンネルは両版の取り込みでノートに残らず、NDMS の CLI とアレンジ再生の Note On は ch 1 に集約された。元チャンネルの保持は未達。同じ 8f045fbb の Linux x86_64 ワークスペース試験では、末尾が破損した音声の取り込みと履歴作成を拒否した。 | [破損音声の拒否試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/crates/session/tests/typed_edits.rs#L1058)・[固定 Nota の取り込み実装](https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/src/managed/Nota.Application/Midi/MidiFileReader.cs#L88)・[実測記録](https://github.com/geekjapan/NDMS/issues/16#issuecomment-8271130235) |

<a name="p16"></a>

## P16　再生と同じ経路でミックスとステムを書き出す

[受け入れ条件](../roadmap.md#p16) ・ [Issue #17](https://github.com/geekjapan/NDMS/issues/17)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P16.01 | 無加工ミックスを float WAV に書き出す | PASS | 再読込した float WAV の PCM が、別のブロック長で処理したオフライン出力の対応区間と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L80) |
| P16.02 | 16 bit と24 bit の WAV と FLAC を復号する | PASS | 各ビット深度で両形式のフレーム数と全 PCM が一致し、丸め規則から求めた量子化値にも一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L157) |
| P16.03 | 書き出した MP3 を復号する | PASS | 遅延と末尾パディング付きのステレオ MP3 を復号し、補正後の長さと試験インパルスの値が基準内だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L157) |
| P16.04 | 4トラックのステムを合計する | PASS | 四つのステムにミックスと同じ正規化ゲインが使われ、PCM を合算すると主出力と誤差1e-6未満で一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L352) |
| P16.05 | ピークを目標の −1 dBTP に正規化する | PASS | 末尾に置いたパルスを正規化し、固定版の4倍測定器の参照値を使って −1 dBTP との差が0.1 dB以内と確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L395) |
| P16.06 | 書き出しのディザー設定を切り替える | PASS | 設定を切り替えると16 bit WAV と FLAC の PCM が変化した。24 bit、float WAV、MP3 は一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L157) |
| P16.07 | 拍子変更後に1小節の余韻を付ける | FAIL | 8f045fbb と固定 Nota の書き出しを同じ合成入力で照合した。余韻なしは 96,000 フレームで一致した。拍子マーカーなしでは基本拍子の分子に従い、4/4 で 96,000、6/8 で 144,000 フレームを追加し、両版で一致した。48 kHz・120 BPM の 4/4→6/8 では終端1小節の 72,000 フレームに対して 96,000、6/8→4/4 では 96,000 に対して 144,000 を加えた。固定 Nota は GUI と同じ余韻設定値をハーネスから渡して比較した。実 GUI は未操作で、終端拍子に合わせる条件は未達。 | [NDMS の余韻計算実装](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/crates/export/src/lib.rs#L111-L117)・[固定 Nota の余韻指定実装](https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/src/managed/Nota.App/ExportWindow.cs#L217)・[実測記録](https://github.com/geekjapan/NDMS/issues/17#issuecomment-8271130268) |
| P16.08 | トラックのフリーズを解除する | PASS | フリーズ中の音が元の出力と一致した。解除するとプロジェクト設定と全フレームの出力が元に戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L564) |
| P16.09 | 書き出し途中でキャンセルする | PASS | 書き出し途中のキャンセルで既存の出力先が保たれ、再生レンダラーを元の位置から正しい PCM で再開できた。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/export/tests/export.rs#L429)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L2778) |
| P16.10 | 開始位置と処理ブロック長を変える | FAIL | 8f045fbb と固定 Nota を同じ合成入力で照合した。無加工は 2,501 フレームで区切っても 64・127・317・8192 フレームの各処理ブロック長で、一括と連結の PCM が一致した。コンプレッサー付きは区間ごとに開始した出力を連結すると、どのブロック長でも一括出力と一致せず、Mac の両版で最大絶対差は約 0.08521。同じ区間条件でのブロック長間の一致は確認した。固定 Nota の 64・127・317 フレームはエンジンの直接呼び出しで、公開書き出し経路は 8192 フレーム。固定 Nota の公開書き出しの PCM 比較は書き出しごとに新しいエンジンを用いた結果で、同一エンジンを再利用した反復書き出しは別条件。 | [NDMS の既定シーク試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/crates/export/tests/export.rs#L183)・[固定 Nota の区間書き出し実装](https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/src/managed/Nota.Infrastructure/Audio/AudioExporter.cs#L127)・[実測記録](https://github.com/geekjapan/NDMS/issues/17#issuecomment-8271130268) |

<a name="p17"></a>

## P17　残りの内蔵楽器を識別子ごとに移植する

[受け入れ条件](../roadmap.md#p17) ・ [Issue #18](https://github.com/geekjapan/NDMS/issues/18)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P17.01 | 台帳の全楽器に同じ単発イベントを送る | PASS | 全 15 音源に音高 36、強さ 91 を送った。保持開始 256、解放 7,168。無入力時も含めた PCM 差は 10⁻⁶ 以内。Mosaic の補助ボイス数が 0 になる時点は 128 フレームずれた。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/rt-check/single_note.py) |
| P17.02 | Aurora の取り込みテーブルを保存する | PASS | WAV から Aurora のテーブルを作って保存し、外部素材を外して開き直した。テーブルと発音が一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/instruments/aurora.rs#L761) |
| P17.03 | Mosaic に試験用 SF2 と SFZ を読み込む | PASS | 両形式のゾーンと発音する鍵域を照合し、取り込んだ両プロジェクトは原本を外した後も再読込時の音が一致した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/mosaic/sf2_import.rs#L123)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/mosaic/sfz.rs#L112)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/mcp_host/mosaic_import_tests.rs#L103) |
| P17.04 | Grain の元素材を移動して再リンクする | PASS | 元の WAV を移動すると欠損として検出され、移動先を素材の許可済み検索先に加えると楽器を準備できた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/grain.rs#L91) |
| P17.05 | Rhythm の各パッドを個別に鳴らす | PASS | 8パッドを個別に鳴らし固定版の音と照合した。一方のパッドの値を変えても、もう一方の発音は同じだった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/rhythm.rs#L70)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/rhythm.rs#L282) |
| P17.06 | Monolith の旧設定を開く | PASS | 旧版の kind 13 が Monolith として残り、短い旧設定で鳴らした PCM が固定版の基準内だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/instruments/tests/synth_devices.rs#L154) |
| P17.07 | 最大ボイスを超える数の音を送る | PASS | 音源 15 種を指定の発音数まで使い、超過時の残存音か固定スロットの再始動を比較した。Mosaic は同じ MIDI バイトに丸まる 2 入力の PCM 差も元版と一致した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/instruments/voice_steal.py)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/live_midi.rs#L1010) |
| P17.08 | サステインで音を保持したまま停止する | PASS | CC64 で保持したアレンジの音は停止後に消えた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/track_instrument/p17_tests.rs#L111) |
| P17.09 | 楽器を複製して片方だけ変更する | PASS | 15 音源をそれぞれ複製し、片方の設定だけ変更した。再読込しても元の設定は変わらなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/track_instrument/p17_tests.rs#L57) |
| P17.10 | 再生レート変更後に楽器を再初期化する | PASS | 44.1 kHz から 96 kHz に切り替え、古い発音の残留がなく、新レートの出力が有限値になることを確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/track_instrument/p17_tests.rs#L195) |

<a name="p18"></a>

## P18　音声エフェクトの特性と状態をそろえる

[受け入れ条件](../roadmap.md#p18) ・ [Issue #19](https://github.com/geekjapan/NDMS/issues/19)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P18.01 | 29 種のエフェクトへ基準信号を渡す | PASS | fa033b6 で 29 種すべての申告遅延が固定版と一致した。出力の最大絶対差は 7.153 × 10⁻⁷ 以下。同じ版で 29 種の連続試験も実施した。単体試験の期限超過と Strata の 2 回の失敗は計測表に記録した。 | [計測表](effects.md)・[照合](https://github.com/geekjapan/NDMS/blob/fa033b61fe4bc630aae433ee31155258c4ade62c/tools/rt-check/effects.py)・[試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/dynamics.rs#L276)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/color.rs#L460)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/modulation.rs#L170) |
| P18.02 | Utility の左右片側だけを反転する | PASS | 左右が異なる二つの入力で、左チャンネルだけが符号反転し、右の値は入力と一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/core.rs#L133) |
| P18.03 | EQ の位相モードを切り替える | PASS | EQ の3位相モードで申告遅延とインパルス応答の値を固定版と照合し、ブロック長を変えても同じ結果になった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/core.rs#L169) |
| P18.04 | Compressor の外部入力を切り替える | PASS | 外部キーの切替で減衰が始まる位置はキーの立ち上がりと同じ777フレーム目だった。固定版の応答点とも一致した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/insert_effects.rs#L125)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/dynamics.rs#L276) |
| P18.05 | Delay と Reverb に短い信号を入れる | PASS | 短い信号を与え、Delay の反復と Reverb の残響が固定版の消音位置まで続くことを確認した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/delay.rs#L169)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/delay.rs#L139) |
| P18.06 | 休止したエフェクトへ信号を戻す | PASS | 長い無音の後の最初の入力を処理し、各エフェクトが申告した遅延位置でインパルスが出力された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/dynamics.rs#L429) |
| P18.07 | 飽和系へ大振幅の信号を渡す | PASS | 大振幅の入力を飽和系に渡した。出力は有限で、固定版の応答との最大差は 9.54 × 10⁻⁷ 以下だった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/color.rs#L648)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/color.rs#L757) |
| P18.08 | A/B の片側を編集して切り替える | PASS | ヘッドレス画面で Utility の二つの状態を保持した。切替後の PCM は各側と一致し、B から A にコピーすると両側が一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/compare/tests.rs#L159) |
| P18.09 | 再生途中にマスターの同期速度を変える | PASS | ブロックの途中でマスターが120から240 BPMになる曲で、同期 Auto Pan が変化するフレーム位置を照合した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/insert_effects.rs#L270) |
| P18.10 | FFT 系を複数のブロック長で処理する | PASS | 64、128、512 フレームで FFT を使う Color と Fusion の経路を処理し、補償後のピーク位置と分割境界の PCM を固定版と照合した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/insert_effects.rs#L444)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/effects/tests/spectral.rs#L559) |

<a name="p19"></a>

## P19　ラックと入れ子の参照を復元する

[受け入れ条件](../roadmap.md#p19) ・ [Issue #20](https://github.com/geekjapan/NDMS/issues/20)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P19.01 | racks-v8 の旧状態と参照出力を復元する | PASS | 旧インストゥルメントラックの設定と収録 PCM を照合し、旧オーディオラックも収録済みの出力点と一致した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/racks/tests/instrument.rs#L185)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/racks/tests/instrument.rs#L225)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/racks/tests/audio.rs#L351) |
| P19.02 | Instrument Rack の鍵域を分ける | PASS | 境界の59と60の音を送り、左右に分けた該当チェーンから発音し、録音済みの参照 PCM に一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/racks/tests/instrument.rs#L116) |
| P19.03 | Drum Rack のパッドを複製する | PASS | 入れ子のパッドを複製し、複製先だけのエフェクトを編集しても元パッドの値が変わらないことを確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/rack_transactions.rs#L787) |
| P19.04 | Audio Effect Rack の直列と並列を切り替える | PASS | 左右のゲインが異なるチェーンでモードを切り替え、直列と並列の出力値を固定版の応答点とも照合した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/racks/tests/audio.rs#L39)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/racks/tests/audio.rs#L223) |
| P19.05 | MIDI Effect Rack に CC を送る | PASS | MIDI Effect Rack のステップ CC で、アドレスを指定したオーディオチェーンだけが変化した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/midi_effect_routing.rs#L136) |
| P19.06 | 一つのマクロを複数の対象に結ぶ | PASS | 1 本のマクロから複数の対象へ同時に値を送り、各対象が固有の上限と下限を守った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/rack_transactions.rs#L1067) |
| P19.07 | Drum Rack のパッドをサイドチェーンに使う | PASS | 選択した Drum Rack のパッドだけがコンプレッサーを動作させ、他のパッドでは減衰しなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/device_sidechain.rs#L116) |
| P19.08 | ラックのチェーンを並べ替えて Undo する | PASS | 外側と入れ子のチェーン編集で CC、CV、サイドチェーンを追従させ、Undo で元の設定と文書全体が一致した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/rack_transactions.rs#L974)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/session/tests/rack_transactions.rs#L787) |
| P19.09 | 長さが壊れたラック複製を読み込む | PASS | 短く切ったラックデータは読込エラーになり、すでに復元したラックのデータは同じバイト列で書き出せた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/racks/tests/audio.rs#L87) |
| P19.10 | 4種類のラックを別名保存して再読込する | PASS | ヘッドレス画面で4種に異なる子機器を置き、別名保存後にラック種別とチェーンが一致し、経路を準備できた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/racks/interaction_tests.rs#L40) |

<a name="p20"></a>

## P20　プラグインのスキャン、処理、編集窓を接続する

[受け入れ条件](../roadmap.md#p20) ・ [Issue #21](https://github.com/geekjapan/NDMS/issues/21)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P20.01 | VST3 を実際に読み込んで処理する | PASS | 固定版の公開バックエンドと Rust ワーカーで同一の自作 VST3 を実行した。クラス ID、遅延 0、ゲイン 2 通りのステレオ 128 フレームが一致した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/plugins/compare.py)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/plugin-host/tests/binary_plugins.rs#L28) |
| P20.02 | macOS で AU を挿して再生し保存する | PASS | macOS 標準の Low Pass AU を別プロセスで動かし、再生中の書き出し、保存、復元後の設定と出力を確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/playback/hosted_tests/stock_au.rs#L150) |
| P20.03 | VST2 を専用バックエンドで開く | PASS | 同じ自作 VST2 を両バックエンドで動かした。ID は 4e444732、遅延 0 でステレオ 128 フレームがビット単位で一致した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/plugins/compare.py)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/plugin-host/tests/binary_plugins.rs#L139) |
| P20.04 | スキャンの試験ワーカーを中断する | PASS | 応答しない走査ワーカーを終了して回収し、失敗した対象を示した。終了後も編集を続けられた。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/plugins/src/client.rs#L867)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/plugins/binaries.rs#L379) |
| P20.05 | Unicode パスを2回走査する | PASS | 日本語パスの自作 VST3 を 2 回走査し、同一 ID が一つだけ登録された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/plugins/binaries.rs#L379) |
| P20.06 | プラグインがない環境で曲を開く | PASS | 未導入のプラグイン名を表示し、保存と再読込で不透明な状態データをそのまま保持した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor.rs#L1788) |
| P20.07 | 編集窓で入力し親窓へフォーカスを戻す | PASS | Linux arm64 の Xvfb と Openbox で、自作 VST3 の子窓が A を受け取った。Alt+F4 で閉じると NDMS の親窓にフォーカスが戻り、B が親窓に届いた。別の窓から開始して 2 周確認した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/plugins/native_focus_test.rs#L36) |
| P20.08 | 装置バッファの64、128、512を切り替える | PASS | 64、128、512 フレームの合成コールバックで 64 サンプル単位の受信時刻を照合した。テンポ・拍子の変更とループ境界、補正後の位置を別ブロック幅の基準出力と比較した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/engine/tests/hosted.rs#L932)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/plugin-host/tests/vst2_transport.rs#L20)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/plugin-host/tests/vst3_transport.rs#L32) |
| P20.09 | プラグインの自動化とパラメータを保存する | PASS | 標準の Apple Low Pass で設定とオートメーションを保存し、新しい編集セッションとワーカーで開いて値、曲線とレンダリング結果を照合した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/playback/hosted_tests/stock_au.rs#L150) |
| P20.10 | プラグイン付きで書き出しとフリーズを行う | FAIL | Mac arm64 の NDMS 8f045fbb で Apple Low Pass AU の書き出しと凍結再生は先に一致した。凍結解除後の同じ実時間出力は、FFI 主出力の 比較のフレーム番号 128（0 始まり）で両回とも不一致だった。別の Desktop ループ試験では callback 64 の初回レンダー比較で両回とも不一致だった。各実行の終了値は 101 で、原因は未確定。旧版では解除後に実時間出力へ戻ることを確認していた。 | [実測記録](https://github.com/geekjapan/NDMS/issues/21#issuecomment-8273829287)・[旧版のフリーズ試験コード](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/plugin_host/runtime/stock_freeze_test.rs#L87) |

<a name="p21"></a>

## P21　Arrangement と各クリップエディターを仕上げる

[受け入れ条件](../roadmap.md#p21) ・ [Issue #22](https://github.com/geekjapan/NDMS/issues/22)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P21.01 | リンク反復を編集して一つだけ個別化する | PASS | リンク先にも音程が反映された。個別化した反復だけを再編集すると、他の反復の音程は維持された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/arrangement.rs#L2338) |
| P21.02 | 拍子変更点をまたいでスナップする | PASS | 4/4 から 3/8 の境界を越えて移動し、プレビューのグリッド線と確定した拍位置が一致した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/arrangement/timeline_input_tests.rs#L108) |
| P21.03 | 再生中に横方向へズームする | PASS | 再生中の状態で egui にズーム入力を送り、倍率が上がってもポインター下の拍と選択クリップが維持された。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/arrangement.rs#L2534) |
| P21.04 | Pattern の一ステップを変更する | PASS | egui で 1 ステップを押すと Piano Roll にノートが描かれ、生成した PCM に音が出た。行ごとの通常分割と 3 連符、試聴、Undo と再読込も確認した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L2706)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor/tests/pattern.rs#L148)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor/tests/pattern.rs#L526) |
| P21.05 | MPE と CC のレーンを同時に編集する | PASS | egui に両レーンが描かれ、操作すると選択ノートの MPE とクリップの CC が更新された。非選択ノートは変更されなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L2826) |
| P21.06 | 音声クリップを分割して端を伸ばす | PASS | egui で逆再生クリップを分割して端を伸ばし、フェード後の PCM を確認した。元素材の長さを超えるトリム要求は拒否された。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L3167)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L3098) |
| P21.07 | オートメーション区間を移して戻す | PASS | 区間移動で移動元と移動先の外側の補間値が保たれた。セッションに反映した変更は一度の Undo で元のカーブに戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor/lanes.rs#L785) |
| P21.08 | 分離したピアノロールで別トラックへ移す | PASS | egui でピアノロールを分離し、対象クリップを移すと詳細欄に移動先のトラック名と開始拍が表示された。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L3536)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L3407) |
| P21.09 | 数値を編集中に曲を保存する | PASS | egui の数値欄に未確定値を入力して保存すると、再読込したファイルに確定済みの値が残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/editor.rs#L2238) |
| P21.10 | キーボードだけでテイクを選択する | PASS | キー操作で 3 テイクの選択を変えた。フォーカスした項目の値と再生対象が連動した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/workspace_ui.rs#L2177) |

<a name="p22"></a>

## P22　Session、Modular、Mixer を同じ状態に接続する

[受け入れ条件](../roadmap.md#p22) ・ [Issue #23](https://github.com/geekjapan/NDMS/issues/23)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P22.01 | Session を録音して Arrangement で開く | PASS | 録音した二つのクリップの開始拍と長さが一致した。保存後も録音時と再生波形が一致し、egui の Arrangement で対象を選べた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/record/capture.rs#L2085) |
| P22.02 | 予約したシーン起動を取り消す | PASS | egui の取消操作で予約表示が消えた。予約していない対照と PCM が一致し、テンポも毎分 120 拍のままだった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/studio/tests.rs#L198) |
| P22.03 | Modular で送信先を変更する | PASS | Modular からセンドを付け替えた。送信先のストリップでメーターが動き、再生音と Undo 後の経路も一致した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/p22_views/live_routing.rs#L217)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/p22_views.rs#L291) |
| P22.04 | コンプレッサーのサイドチェーンを付け外しする | PASS | コンプレッサーのキーを選択し、切断と Undo で圧縮後の PCM が切り替わった。EQ でも選択を確認した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/p22_views/live_routing.rs#L279)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/p22_views/live_routing.rs#L355) |
| P22.05 | Modular で CV の深さを変える | PASS | egui の深さ欄に変更値が戻った。PCM の増幅率は対象のゲイン範囲と深さに対応し、両端の値も一致した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/studio/tests.rs#L463)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/studio/tests.rs#L549) |
| P22.06 | Cue と Main を別出力ペアで監視する | PASS | 六チャンネルの出力処理で Cue と Main が指定ペアに分かれ、各フレームで他のチャンネルへ混ざらなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/io/src/lib.rs#L807)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/realtime/tests/exchange.rs#L914) |
| P22.07 | 畳んだラックを分離窓で操作する | PASS | egui で畳んだラックを開き、別トラックを選択しても元のラックだけが編集された。ドックに戻すと元のボタンにフォーカスが戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/window/tests.rs#L138) |
| P22.08 | 機器カードで A と B を順に切り替える | PASS | egui の Utility カードで A と B を切り替えるたびに選択表示が変わり、パラメータと PCM が各設定の値に戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/compare/tests.rs#L159) |
| P22.09 | 登録済み機器のカードを一つずつ操作する | PASS | 音源 17、音声エフェクト 29、MIDI エフェクト 6、ラック 4 と External MIDI の計 57 種で、カード操作と編集の取り消しを確認した。Custom 3 種は P25.08 で検査した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/card_tests.rs#L9)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/racks/interaction_tests.rs#L40)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/card_tests.rs#L241) |
| P22.10 | 対象を削除して Undo で復元する | PASS | リターントラックを削除すると古い編集要求が拒否された。取り消すと元のトラックと機器のフォーカスが戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L2433) |

<a name="p23"></a>

## P23　ブラウザー、プリセット、設定と操作環境を移す

[受け入れ条件](../roadmap.md#p23) ・ [Issue #24](https://github.com/geekjapan/NDMS/issues/24)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P23.01 | Unicode 名の素材を検索してドラッグする | PASS | Unicode 名の素材を検索してアレンジにドロップし、ポインター直下のトラックと拍に配置した。再読込でも素材を保持した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/browser.rs#L2125) |
| P23.02 | プリセットを曲から独立して試聴する | PASS | プリセットを試聴しても、開いている曲と Undo・Redo の両方が変わらなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/browser.rs#L2275) |
| P23.03 | 既存機器にユーザープリセットを適用する | PASS | Operator から採取したプリセットを同じ機器へ適用し、一度の Undo で適用前のパラメータ値に戻った。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/browser/presets.rs#L454)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/browser/presets.rs#L586) |
| P23.04 | お気に入りとタグを変えて再起動する | PASS | 設定を保存してブラウザーを作り直すと、タグで絞ったお気に入り二件が保存時と同じ順序で表示対象になった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/browser.rs#L1839)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/browser/library.rs#L212) |
| P23.05 | ショートカットの競合を設定する | PASS | 開く操作に保存と同じキーを入力すると競合エラーが設定され、元の割当が保たれた。修飾キーの異なる操作は一件だけ反応した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/settings.rs#L1098)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/settings.rs#L1219) |
| P23.06 | MIDI Learn と自動割当を併用する | PASS | 自動割当が有効な状態で同じ MIDI 入力を与えると、学習したパン変更が一件だけ生成され、音量変更は発生しなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/midi_monitor/controller.rs#L694) |
| P23.07 | 実機のノブと LED を同期する | BLOCKED | 送信失敗時の再送と LED 消灯の要求を確認した。物理コントローラーのノブと実際の LED を UI と照合した記録はない。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/midi_monitor/controller.rs#L878) |
| P23.08 | テーマを試し Classic と現行を切り替える | NOT RUN | 8f045fbb の Linux x86_64 ワークスペース試験で MCP テーマのプレビュー取消により配色が戻ることを確認した。New／Classic は選択時に即時確定し、設定画面を取り消しても選択が残る。固定 Nota も選択時に保存・適用する。Linux x86_64 で、分離したミキサー・クリップ・機器の合成入力によるオフスクリーン描画を確認した。実アプリの全窓を通した操作は未実施。 | [プレビュー取消の試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/apps/desktop/src/settings.rs#L6419)・[分離画面の切替試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/apps/desktop/src/theme/offscreen/appearance_tests.rs#L253)・[固定 Nota の選択保存実装](https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/src/managed/Nota.App/PreferencesWindow.cs#L1153)・[検証記録](https://github.com/geekjapan/NDMS/issues/24#issuecomment-8270044041) |
| P23.09 | 表示言語を変更して未訳項目を開く | PASS | 日英の表示と停止操作を egui で確認した。日本語設定の分離ラックでは未訳のチェーン追加が英語で表示され、操作できた。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/workspace_ui.rs#L2438)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/devices_editor/window/tests.rs#L138)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/settings.rs#L1098) |
| P23.10 | 試験カタログで取得から削除と再起動まで行う | PASS | ローカルカタログで導入、取消、更新、削除を実行した。壊れた配布物を拒否し、再読込後も元の設定と組み込み資料が残った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/catalog/tests/distribution.rs#L123) |

<a name="p24"></a>

## P24　同じ編集操作を MCP から安全に使えるようにする

[受け入れ条件](../roadmap.md#p24) ・ [Issue #25](https://github.com/geekjapan/NDMS/issues/25)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P24.01 | MCP クライアントから機器の値を変える | PASS | ループバックのクライアントから機器を変更し、画面と PCM の両方が変わった。Undo 1 回で復元できた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/downloads/mcp/tests/desktop.rs#L129) |
| P24.02 | 新規設定で MCP の待受を確認する | PASS | 初期設定で Desktop を起動し、MCP サーバーが生成されていないことを確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L2548) |
| P24.03 | MCP を有効化して待受アドレスを調べる | PASS | 固定ポートと自動割当の両方でサーバーを起動し、実際の待受アドレスが 127.0.0.1 だった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L2602) |
| P24.04 | core と all の公開ツールを比べる | PASS | 共有を許可した試験構成で core の 13 件と all の 339 件を照合し、NDMS 独自の 2 件を区別した。掲載は実行成功を保証しない。固定版の省略可能な引数との互換性は別に追跡する。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/mcp/filtering.py)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mcp/tests/loopback.rs#L459) |
| P24.05 | 無効な MCP ツールセットを指定する | PASS | 無効なツールセット文字列を指定して起動すると、エラーが設定されて MCP サーバーは生成されなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L2548) |
| P24.06 | MCP の複数値編集に不正値を混ぜる | FAIL | 8f045fbb の Linux x86_64 で、従来の EQ3 試験は不正な傾斜などを含む要求を拒否し、再取得した状態は不変だった。別操作の Twin は未知の項目を報告しつつ有効な値を適用した。グループ化の入力 [5, 0] では、グループ対象外の Master（0）を除いて 5 をグループ化した。この操作では存在しない ID を試していない。混在入力の一括拒否は未達。 | [EQ3 の拒否対照試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/crates/mcp/tests/loopback/device_contract.rs#L329) |
| P24.07 | MCP でラック内の機器を指定して編集する | PASS | 入れ子のラックをアドレスで指定してチェーンと設定を変更した。指定外の隣のラックは空のままだった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mcp/tests/loopback/device_ops.rs#L318) |
| P24.08 | 古い曲宛ての MCP 操作を遅延させる | PASS | HTTP 要求の本文を待たせてから別の曲に切り替えた。遅れて届いたテンポ編集は拒否され、新しい曲のテンポは保たれた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mcp/tests/loopback.rs#L599) |
| P24.09 | MCP の二件の導入要求から一件を選ぶ | PASS | 試験用カタログから 2 件を要求した。所有者が選んだ 1 件だけを導入し、索引に反映した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/downloads/mcp/tests/desktop.rs#L235) |
| P24.10 | MCP を無効化して再接続と再起動を試す | PASS | 停止で通信中の接続が閉じ、再接続も拒否された。再起動後は停止状態と最後に使ったポートとツールセットが保たれた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/main.rs#L2602) |

<a name="p25"></a>

## P25　既存スクリプトとカスタムデバイスを隔離して実行する

[受け入れ条件](../roadmap.md#p25) ・ [Issue #26](https://github.com/geekjapan/NDMS/issues/26)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P25.01 | 承認したツールで複数項目を編集する | PASS | 承認した JavaScript でトラック名、音量、テンポを一括編集し、一度の Undo で曲の全データが編集前に戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/script-host/tests/sandbox.rs#L43) |
| P25.02 | 未承認の埋込スクリプトを含む曲を開く | PASS | 旧版の曲を開くと未承認の警告が出た。復旧した曲では実行とイベント監視が拒否され、セッションの版は変わらなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/project/tests/import.rs#L600)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/tests/recovery.rs#L285) |
| P25.03 | 外部で本文を書き換えた複製を開く | PASS | 外部で本文を編集した複製を開くと元の承認と実行待ちの要求が失効し、以前の許可で実行できなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/scripting/tests/import_and_reopen.rs#L126) |
| P25.04 | スクリプトの実行を途中で止める | PASS | egui の取消ボタンで実行中のプロセスが終了した。曲データと状態が維持され、全 Undo と Redo が元の値を再現した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/scripting/tests/cancellation.rs#L115) |
| P25.05 | 実行上限を超えるスクリプトを動かす | PASS | 上限を超えた処理が終了してエラーが出た。曲の内容は変わらず、egui の実行ボタンが復帰して次の処理を動かせた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/scripting/tests/cancellation.rs#L115) |
| P25.06 | イベント監視を停止する | PASS | 停止で監視登録が消え、次のイベントが処理されなかった。監視中のテンポとミキサーの一時変更は消え、元の曲が保たれた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/scripting/tests.rs#L557) |
| P25.07 | 不正な DSP を読み込み理由を表示する | PASS | 保存済みの不正なプログラムに対しカードに理由を表示し、音声を処理前のまま通した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/custom_devices/tests/workflow.rs#L370)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/custom_devices/tests.rs#L209) |
| P25.08 | 三種の Custom を編集して保存と復元を行う | PASS | 3 種を画面で編集し、別名保存、版復元と再開で値とコードを確認した。明示的に記憶した同一内容だけが復元され、試料やコードを変更すると承認されない。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/custom_devices/tests/workflow.rs#L492)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/custom_devices/tests/workflow.rs#L557)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/custom_devices/tests/workflow.rs#L286) |
| P25.09 | ツールの追加と削除を MCP 一覧で確認する | PASS | 作成したツールが承認と公開の後に MCP 一覧へ現れ、削除後は一覧と呼び出しの両方から消えた。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/scripting/authoring.rs#L956) |
| P25.10 | 旧形式ツールと機器を取り込む | PASS | 旧版 v1 の .notatool と .notadevice を未承認の下書きとして取り込んだ。明示的に承認した後だけ編集結果と処理音が対応した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/scripting/tests/import_and_reopen.rs#L187)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/custom_devices/tests/workflow.rs#L398) |

<a name="p26"></a>

## P26　スマートフォンからの操作を再現する

[受け入れ条件](../roadmap.md#p26) ・ [Issue #27](https://github.com/geekjapan/NDMS/issues/27)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P26.01 | iPhoneのSafariでペアリングしてパッドを押す | BLOCKED | ヘッドレスChromiumと模擬サーバーでパッドのタップと解放を確認した。iPhone実機のSafariで入力と解放を数える試験は未実施。 | — |
| P26.02 | AndroidのChromeで回転と複数指を試す | BLOCKED | ヘッドレスChromiumの合成タッチでは最後の指を取り消すと音が解放された。Android実機での回転は未実施。 | — |
| P26.03 | 既存のSvelteクライアントから接続する | PASS | 9fe2eeb で固定版の Svelte クライアントを Chromium から接続し、ペアリング、ノート送受信、ミキサー、XY、CC、奏法、失効を確認した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/reference/remote/probe.mjs) |
| P26.04 | 期限切れのコードを拒否して新しいコードに更新する | PASS | ペアリング処理に有効期限の時刻を渡すと、古いコードを拒否し、新しく発行したコードでペアリングを許可した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/remote/src/pairing.rs#L269) |
| P26.05 | 演奏専用端末の編集を拒否する | PASS | ループバックで演奏権限のノート入力を受理し、Mixer編集を拒否して履歴を保った。再生ボタンの操作には制御権限が必要。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/remote/tests/loopback.rs#L133)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/remote/tests/loopback.rs#L309) |
| P26.06 | Mixerの遠隔操作をデスクトップで一度に戻す | PASS | 遠隔ミキサーでの連続操作が一度の編集として確定し、Undo 1 回で値とオートメーションが戻った。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/remote/tests/loopback.rs#L858) |
| P26.07 | 切断した端末の保持音だけを止める | FAIL | 基点 b18a369a の Linux ループバックで内蔵 Synth を使用（48 kHz、128 フレーム×1300 ブロック）。2 接続で同一トラックの同音を保持し、片方を切断した。どちらの切断順でも、描画後に残る接続の押鍵を確認したが、最終ブロックの PCM ピークは 1e-6 未満だった。期待は、残る接続の一声が最後の解放まで持続し、その後に無音となること。旧版リンクは切断元の解放通知の根拠。通常解放は別の試験。内蔵 Synth・Sampler・Operator の切断専用候補は別検証。同一チャンネル・同音を接続別に識別できない外部 MIDI 出力は保証未達。他の未検証音源は未判定。実機は未検証で、P26.07 全体と #27 は未完。 | [旧版の通知試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/remote/tests/loopback.rs#L309) |
| P26.08 | 二端末で編集が競合しても古い表示に戻さない | FAIL | 旧 3e46e7f7 の比較手順では二端末の競合パン検査が 1 回成功した。fbf63022 の同梱 NDMS では同じ段階で終了値 1 となり、競合の収束と Undo は確認できず、後段は未到達。具体的な失敗位置と製品原因は未確定。apps、crates、Cargo.lock は 8f045fbb と一致するが、8f045fbb の直接実行ではない。 | — |
| P26.09 | 曲を開き直して旧世代の待機命令を捨てる | PASS | 同じ曲を開き直すと、待機中の移動命令と明示した旧世代の命令を捨て、新世代の移動命令だけで再生位置を更新した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/remote/tests/loopback.rs#L379) |
| P26.10 | USBとWi-Fiの再接続後に表示を確認する | BLOCKED | ヘッドレスChromiumは模擬サーバーとの再接続時に選択を復元した。実際のUSBとWi-Fiで権限、テーマ、シーン、マクロの復元は未実施。 | — |

<a name="p27"></a>

## P27　支援機能と音声解析モデルを個別に検証する

[受け入れ条件](../roadmap.md#p27) ・ [Issue #28](https://github.com/geekjapan/NDMS/issues/28)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P27.01 | モデル未設定でマニュアルの該当項目を読む | PASS | モデル未設定のデスクトップ機能からローカルのTempo項目を検索し、同梱マニュアルの抜粋と参照先を取得した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/connections/assistant.rs#L591)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/assistant/tests/assistant.rs#L29) |
| P27.02 | Askに変更を求めても曲を編集しない | PASS | Askに編集プレビューを要求すると拒否し、曲の内容とリビジョンを保持してUndo履歴を作らなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/connections/assistant.rs#L591)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/assistant/tests/assistant.rs#L74) |
| P27.03 | 確定前のActを中止して曲と履歴を保つ | PASS | Actの提案を確認前に破棄すると、元の曲の内容とリビジョンが維持され、Undo履歴が増えなかった。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/connections/assistant.rs#L613)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/assistant/tests/assistant.rs#L74) |
| P27.04 | 承認したローカルモデルの編集を一度で戻す | PASS | Mac のローカルモデルが返したテンポとトラック名の変更を確認して適用した。1 回の Undo で曲全体が元に戻り、余分な履歴を残さなかった。 | [試験](https://github.com/geekjapan/NDMS/blob/4b405bffa2a327d06c688af1371cdc91a8ea41f0/apps/desktop/src/connections/assistant.rs#L769)・[記録](https://github.com/geekjapan/NDMS/issues/28#issuecomment-8146889281) |
| P27.05 | カタログとツールセットと外部の絞り込みを照合する | PASS | 25 通りの選択と 2 許可条件で 17,150 回の受付・拒否と 14,250 回の資料応答を照合。内部ヘルプの内容は一定。資料 141 件のうち 100 件は翻案。全ツールの編集成功を意味しない。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/mcp/tests/loopback.rs#L459)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/scripting/authoring.rs#L786)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/script-host/tests/sandbox.rs#L127) |
| P27.06 | 許可済み接続の切断後も入力を保ち再試行する | PASS | 許可したローカル接続を要求受信後に切断した。入力を保ったままマニュアルを検索し、明示的な再送後も曲と履歴を変更していない。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/connections/assistant/local/retry_tests.rs#L23) |
| P27.07 | 不完全なモデルを無効扱いして導入状況を表示する | PASS | 不完全なモデルの状態を表示し、そのモデルで解析処理を開始できないことを確認した。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/analysis/tests/workflow.rs#L107) |
| P27.08 | 承認済み解析モデルで合成信号の結果を照合する | PASS | 10 秒の合成信号で両版の MIDI 69 と位置を照合し、各 480,000 フレームの 4 ステムで保存後の最大差は 2.39 × 10⁻⁷ 未満。類似検索は校正音の順位を確認した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/analysis/mcp/tests.rs#L16)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/analysis/tests.rs#L34) |
| P27.09 | 分離を中止して元音源と既存書出し結果を保つ | PASS | モデルを使った分離を途中で取り消した。遅れて成功結果が届いても反映せず、元音源と既存の書き出しを保持した。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/analysis/tests/workflow.rs#L192)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/analysis/tests/workflow.rs#L141) |
| P27.10 | ログと設定に秘密情報や私的なパスがないか調べる | PASS | Ask、Act、解析、共有の 9 例で標準出力と標準エラーに合成マーカー 11 個の出現は 0 件。共有中と失敗後の設定にも入力情報が残らなかった。最近開いた曲の一覧と外部サービスは対象外。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/connections/assistant/local/retry_tests.rs#L115)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/analysis/tests.rs#L269)・[試験3](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/analysis/tests/workflow.rs#L270) |

<a name="p28"></a>

## P28　Windows と Linux で機器と画面の互換性を確認する

[受け入れ条件](../roadmap.md#p28) ・ [Issue #29](https://github.com/geekjapan/NDMS/issues/29)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P28.01 | WASAPI共有で録音と再生を校正する | BLOCKED | 合成入力で録音レイテンシ補正後の開始位置とサンプルを検査した。WindowsのWASAPI共有で実入出力は未実施。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/recording/capture.rs#L678) |
| P28.02 | WASAPI排他で未対応の設定から復帰する | BLOCKED | 未対応設定のエラーを与えると共有へ切り替える設定を生成し、出力先とチャンネルを保った。Windowsの排他デバイスでの復帰は未実施。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/playback/wasapi.rs#L186) |
| P28.03 | ASIO物理入出力の順序と遅延を照合する | BLOCKED | 合成データでASIOのPCM変換と欠損レーンの番号を確認した。物理入出力の同時動作、遅延、未使用出力は未実施。 | [試験1](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/io/src/asio_format.rs#L221)・[試験2](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/record.rs#L1407) |
| P28.04 | ASIOの初期化失敗でWASAPIに切り替える | BLOCKED | 合成ASIOの切断済み設定で再接続を促した。WindowsでASIO初期化を失敗させてWASAPIで出力する試験は未実施。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/apps/desktop/src/playback.rs#L2429) |
| P28.05 | WinMM機器の再接続で二重入力を防ぐ | BLOCKED | 模擬MIDI出力の再接続では古いノートを破棄し解放を送った。WinMM入力の実機を再接続する試験は未実施。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/external_midi.rs#L1214) |
| P28.06 | LinuxのPulseAudioとALSAで録音再生する | BLOCKED | 合成入力から録音を確定した。LinuxでPulseAudioとALSAの各機器を開き、再生と録音を通す試験は未実施。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/recording/capture.rs#L328) |
| P28.07 | ALSA MIDI実機でノートとCCと解放順を照合する | BLOCKED | 合成MIDIポートで各経路のノート解放とCCの順序を検査した。ALSA MIDI外部機器の送受信は未実施。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/external_midi/synthetic.rs#L609) |
| P28.08 | WaylandとX11で最大化と全画面を三周する | PASS | Linux arm64 の Xvfb と Weston で最大化、全画面、解除を各 3 周以上実施。混在 DPI の実画面は含めていない。 | [記録](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/docs/verification/linux.md) |
| P28.09 | Linuxでポータルと音声出力を使わずに起動する | PASS | Linux arm64 で音声機器とセッションバスを与えず起動し、無音出力の表示と Zenity の選択窓を確認した。選択を取り消し、元の曲に戻って終了した。 | [画面](linux.md#2-台の仮想出力で表示倍率を切り替える) |
| P28.10 | 両 OS で VST3 と VST2 の状態と編集窓を復元する | BLOCKED | f84b227 の自作 VST2・VST3 で、保存、再承認、ゲインと PCM の復元、編集窓の再表示を確認した。Linux arm64 は Xvfb、Windows x64 版は Wine 9 を使用。Windows 実機の確認が残る。 | [試験](https://github.com/geekjapan/NDMS/blob/f84b22738a631e441521f60627e86ebae6e5406e/crates/ffi/src/plugin_host/runtime/track_effect/tests/portable_editor_reload.rs#L17)・[手順](../../tools/abi/portable_editor_probe.md) |

<a name="p29"></a>

## P29　既存クライアントと Rust の C ABI を照合する

[受け入れ条件](../roadmap.md#p29) ・ [Issue #30](https://github.com/geekjapan/NDMS/issues/30)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P29.01 | 元のNota.EngineからRustで基準曲を再生する | PASS | 未改変の Nota.Engine.dll と C から Rust ライブラリを呼び、左右 8,192 フレームの PCM が基準データとバイト単位で一致した。読込先に旧エンジンはなかった。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/abi/Client.cs) |
| P29.02 | 各OSのライブラリで公開シンボルを列挙する | PASS | macOS、Linux、Windows の arm64 と x86_64 で各 1,264 関数を確認した。NDMS 拡張は macOS が 9 件、ほかの OS は 15 件。 | [照合](https://github.com/geekjapan/NDMS/blob/a2028ab7c5e456634eb1bec76f7331352d0f8e5e/tools/abi/portable_contract.py) |
| P29.03 | Cから各ABIのサイズと整列とオフセットを照合する | PASS | 6 環境とも 53 構造体のサイズと整列、306 フィールドの位置が一致した。各対象向けに C11 の静的検査もコンパイルした。 | [手順](https://github.com/geekjapan/NDMS/blob/a2028ab7c5e456634eb1bec76f7331352d0f8e5e/tools/abi/README.md#L134)・[照合](https://github.com/geekjapan/NDMS/blob/a2028ab7c5e456634eb1bec76f7331352d0f8e5e/tools/abi/portable_contract.py) |
| P29.04 | 日本語のパスと名前をUTF-8で往復する | PASS | 日本語名の WAV とデータディレクトリを使い、C と既存の .NET クライアントで「さくらのトラック」を設定して名称を読み戻した。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/abi/smoke.py) |
| P29.05 | 拒否対象の引数で既定の結果コードと状態を確認する | PASS | ヘッダーと固定版の挙動が一致する 13 API で拒否 26 件を比較した。結果コード、編集回数、読戻しと Undo・Redo の履歴が一致した。全関数の引数全域は対象外。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/abi/groups/rejected_edits/probe.c)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/audition.rs#L1716) |
| P29.06 | 曲を切り替えてC ABIの古い対象を拒否する | PASS | C から曲を初期化して同じ番号のトラック、変調元、Master EQ を作り直した。古い識別子での変更を拒否し、現在の識別子での操作だけが反映された。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/abi/groups/project_generation/probe.c)・[試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/state.rs#L3967) |
| P29.07 | 稼働中のオフライン切替とレート契約を照合する | PASS | 稼働中の切替を拒否。小数レートを含む共通 31 ケースと再生位置の連続 15 段階が一致した。停止を要求する API を稼働中に呼んだ場合のレート変更は契約外の差として残る。 | [条件](https://github.com/geekjapan/NDMS/blob/ae6665ac421d3ee3e7bbf0c9d642b80447254d07/tools/abi/offline_transition/README.md#L28)・[試験1](https://github.com/geekjapan/NDMS/blob/ae6665ac421d3ee3e7bbf0c9d642b80447254d07/crates/ffi/src/offline_transition_tests.rs#L9)・[試験2](https://github.com/geekjapan/NDMS/blob/ae6665ac421d3ee3e7bbf0c9d642b80447254d07/crates/ffi/src/offline_transition_tests.rs#L224)・[試験3](https://github.com/geekjapan/NDMS/blob/ae6665ac421d3ee3e7bbf0c9d642b80447254d07/crates/ffi/src/offline_transition_tests.rs#L347) |
| P29.08 | C#から保存と履歴とテンポと録音を試す | FAIL | 旧比較では両側とも 280 メソッド・4,618 項目が合格した。8f045fbb と固定 Nota ea4778c2 の今回の既定 C# 比較は 43 メソッドで、固定版は 1,073/1,073、NDMS は 1,070/1,073。Mac arm64 の比較では、記録の停止直後に NDMS だけが記録前の値を返した。Redo 後は音量とパラメーターとも両版で 0.589999974 に一致したが、停止直後の値と Redo 後の値の一致検査は NDMS の音量とパラメーターで各 1 件が不合格だった。TempoMapCorrectnessTests.Run の録音自己試験も 1 件不合格だった。 | [既定 C# 比較の実行手順](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/tools/abi/upstream_managed/run.py) |
| P29.09 | 同じ入力と処理モードで既存性能試験を通す | PASS | Mac arm64 で同じ WAV と直列出力を使い、20 組の中央値が絶対上限と相対差 15% の基準を満たした。元版の負荷試験 4 条件も各 5 組で基準内。取り込み時間の増加は別途計測した。 | [照合](https://github.com/geekjapan/NDMS/blob/a8bc9abe26d16d46befc30ce18a472d9b8946a50/tools/abi/perf/compare.py)・[記録](https://github.com/geekjapan/NDMS/issues/30#issuecomment-8147735593) |
| P29.10 | 全C ABI関数の呼出し証拠を集計する | PASS | macOS arm64 で編集窓 6 件を含む元版の 1,264 関数すべてを C と .NET から呼び出した。NDMS 拡張 9 件は別に合格。公開名の完全一致や他環境の実行とは別の判定。 | [照合](https://github.com/geekjapan/NDMS/blob/4b405bffa2a327d06c688af1371cdc91a8ea41f0/tools/abi/groups.py)・[記録](https://github.com/geekjapan/NDMS/issues/30#issuecomment-8146888446) |

<a name="p30"></a>

## P30　6 配布対象で復元と切り戻しを確認する

[受け入れ条件](../roadmap.md#p30) ・ [Issue #31](https://github.com/geekjapan/NDMS/issues/31)

| 番号 | 操作 | 結果 | 確認したこと・残る条件 | 根拠 |
|---|---|---|---|---|
| P30.01 | macOS arm64のDMGで共通手順を通す | NOT RUN | arm64 の DMG 内で v39 の編集、別名保存、履歴復元、基準音との照合、純正 AU の処理を確認。クリーン環境での初回起動と実機録音は未実施。 | [記録](README.md#mac-用-dmg-の照合) |
| P30.02 | macOS x86_64で共通手順とAU読込を通す | NOT RUN | x86_64 の DMG 内の実行ファイル 5 本の依存を照合し、Rosetta で編集、復元、純正 AU の試験を実行。Intel Mac での実機試験は未実施。 | [記録](README.md#mac-用-dmg-の照合) |
| P30.03 | Windows x64に設定を保ってインストールする | BLOCKED | 旧音声設定をRustで読んで他の設定を保持した。Windows x64でインストールしWASAPIで共通手順を通す試験は未実施。 | [試験](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/crates/ffi/src/audio/config.rs#L115) |
| P30.04 | Windows arm64実機で共通手順とMIDIとVSTを試す | BLOCKED | Windows arm64実機でインストール、録音、再読込までの共通手順とネイティブ依存、MIDI、VSTの復元は未実施。 | — |
| P30.05 | Linux x86_64でAppImageとNixを起動する | BLOCKED | x86_64 の AppImage と Nix をエミュレーションで起動し、履歴復元、書き出し、合成 VST2・VST3 の編集窓を確認した。実機の録音を含む共通手順は未実施。 | [記録](README.md#同じソースから作った-dmg-と-appimage) |
| P30.06 | Linux aarch64で両配布物と実機入出力を試す | BLOCKED | aarch64 の AppImage と Nix をコンテナで起動し、履歴復元、書き出し、合成 VST2・VST3 の編集窓を確認した。実機の音声と MIDI の入出力は未確認。 | [記録](README.md#同じソースから作った-dmg-と-appimage) |
| P30.07 | 更新失敗時に以前の実行ファイルとデータに戻す | FAIL | 8f045fbb の Linux 合成更新試験 5 件は配布物の展開前に各終了値 101 となり、切替・再起動・復元まで到達しなかった。データ消失の有無は不明。旧 Mac arm64 の作業用アプリでは旧版で再起動し、設定・曲・履歴のバイト列を復元した。署名済み配布物は未確認。 | [合成更新の復元試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/apps/desktop/src/settings/updates/managed.rs#L858)・[起動拒否時の復元試験コード](https://github.com/geekjapan/NDMS/blob/8f045fbbcddf7341c8b500d134cb90a25e610c69/apps/desktop/src/workspace_ui/help/tests.rs#L769) |
| P30.08 | NDMSで保存した複製を旧版で開く | PASS | NDMS の v39 保存コピーを旧版の ProjectStore で開き、ProjectHistory で初版と最新版を復元した。テンポ、パン則、Utility、設定を確認し、両版の 8,192 フレームが一致した。外部プラグインと画面操作は含まない。 | [照合](https://github.com/geekjapan/NDMS/blob/48a12e9c058980c9d70cf1e58f5d27ee4ce62294/tools/abi/projectstore/rollback.py) |
| P30.09 | 配布物の同梱物と告知と更新先を突き合わせる | FAIL | Mac と Linux の 4 構成で告知ファイルの欠落は 0 件。告知の内容、依存を含む対応ソースの提供、公開更新先が未確認。Windows インストーラー 2 構成も未検査。 | [記録](README.md#同じソースから作った-dmg-と-appimage) |
| P30.10 | 移植台帳と成果物から全六対象の証拠を再集計する | BLOCKED | Mac arm64 と Linux 2 構成で 9 件の記録を照合し、試験曲の復元を確認した。同じ版の Intel Mac と Windows 2 構成、Nix の出力との対応、全構成の実機記録が不足している。 | [記録](README.md#配布対象ごとの検証状況) |
