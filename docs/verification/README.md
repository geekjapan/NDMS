# Rust 版の検証記録

[ロードマップ](../roadmap.md) の各工程について、試した範囲と残る条件を記録する。合成データだけを使った。比較先は [Nota の固定版](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7)。特記のない実測は macOS arm64、Apple M4 Pro、Rust 1.95.0 の Release ビルドで行った。

[304da31](https://github.com/geekjapan/NDMS/commit/304da31) でワークスペースの整形検査と Clippy（警告をエラー扱い）が通過。通常実行で 960 件合格、40 件未実行。固定版の音声、解析モデル、自作 VST、標準 AU、プロセス内のテスト用 MIDI と無音出力を用意し、Release で追加試験も有効にすると 1,007 件が合格し、失敗・除外とも 0 件。ビルド構成によってテスト数が異なる。

単体テストと元版との動作比較は個別に判定する。追加した元版の 34 メソッドでは 521 項目中 320 項目が通過し、41 項目が失敗、160 項目に未到達。内訳と手順は[元版クライアントの検証](#元版クライアントの検証)を参照。

## 工程ごとの到達点

完了を確認したのは P01〜P04。P05 以降は途中経過である。表のコミットはその行の測定対象を示す。合否は個別の試験について記録し、未実行の条件を含めて工程を閉じない。各工程のリンクに 10 件ずつの受け入れ条件がある。

| 工程 | 検証した版 | 確認した内容 | 判定の範囲・残る確認 |
|---|---|---|---|
| [P01](https://github.com/geekjapan/NDMS/issues/2) | [e759834](https://github.com/geekjapan/NDMS/commit/e759834) | 固定版のビルド、比較器の失敗検出、合成入力のハッシュを確認。 | 固定した v39 の入力が基準。 |
| [P02](https://github.com/geekjapan/NDMS/issues/3) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba) | 版番号なしと v1〜39 を開き、v40 を拒否。 | 各旧版の実保存例を集める。 |
| [P03](https://github.com/geekjapan/NDMS/issues/4) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba) | 拍、フレーム、拍子の変換を共通化。 | 基準の変換ケースを通過。 |
| [P04](https://github.com/geekjapan/NDMS/issues/5) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba) | 64、128、512 フレームで左右ピークと全 PCM が一致。 | 8,192 フレームの基準曲で検証。 |
| [P05](https://github.com/geekjapan/NDMS/issues/6) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | 1,000 ノートの移動と Undo 後の全ノート取得を 20 組比較。 | FAIL。絶対上限内。元版比 15% を超える。 |
| [P06](https://github.com/geekjapan/NDMS/issues/7) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | 10 MiB の保存から元版での再読込までの中央値は 42.984 ms。Unicode 名、未知キー、参照音声も照合。 | 全受け入れ例を同じ版で再実行。 |
| [P07](https://github.com/geekjapan/NDMS/issues/8) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | 100 版を一覧にし、第 38 版の編集可能な複製を復元。中央値 63.542 ms。 | 書き込み中断と再起動を含む全手順の再実行。 |
| [P08](https://github.com/geekjapan/NDMS/issues/9) | [8559845](https://github.com/geekjapan/NDMS/commit/8559845) | Mac で Gain を変更し、別名保存、WAV 出力、終了キャンセルを確認。 | 日本語 IME の変換途中と読み上げ。 |
| [P09](https://github.com/geekjapan/NDMS/issues/10) | [d985552](https://github.com/geekjapan/NDMS/commit/d985552) | 定周期再生の 4 区間、計 90 万ブロックで PCM 一致。Mach の時間制約ポリシーで期限超過なし。 | 通常スケジューリングで発生した超過と実出力の切り分け。 |
| [P10](https://github.com/geekjapan/NDMS/issues/11) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | CoreAudio の無音出力と専用の CoreMIDI 接続で検証。 | 外部機器の往復、抜き差し、音出し。 |
| [P11](https://github.com/geekjapan/NDMS/issues/12) | [1c64643](https://github.com/geekjapan/NDMS/commit/1c64643) | 32 トラック、4 リターンの定周期比較は期限超過 0、PCM 一致。 | 追加の配線・サイドチェイン試験で未達あり。 |
| [P12](https://github.com/geekjapan/NDMS/issues/13) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | テンポレーン、Session の録音後フォロー、カウントインを元版の C# テストで確認。 | 0709b5a の定周期比較で Rust に期限超過 2 回。 |
| [P13](https://github.com/geekjapan/NDMS/issues/14) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | MIDI 効果のパラメーターとラックマクロをオートメーションで駆動。発音位置とコールバックの割当を検査。 | 対象外のパラメーターと定周期試験の再測定。 |
| [P14](https://github.com/geekjapan/NDMS/issues/15) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | 録り直し、録音後の Undo、複数入力とテイク長を合成入力で照合。 | 校正済みの物理ループバック、長時間の実機録音。 |
| [P15](https://github.com/geekjapan/NDMS/issues/16) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | Warp 無効時の実時間、フリーズ後の保存、取込済み音声の保持を照合。 | 長尺素材と実機でのストリーミング負荷。 |
| [P16](https://github.com/geekjapan/NDMS/issues/17) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | ミックス、範囲、ステム、正規化、ディザー、圧縮形式の再取込を検査。 | 全形式の長時間比較。 |
| [P17](https://github.com/geekjapan/NDMS/issues/18) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | 音源変更、Twin パターン編集と変換、キーボード演奏。固定プリセットを合成 MIDI で比較。 | 全プリセットと連続演奏での計測。 |
| [P18](https://github.com/geekjapan/NDMS/issues/19) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | 固定版の信号、状態復元、反応と自動化を Release 追加試験で検査。 | Fusion の残る波形差と長時間比較。 |
| [P19](https://github.com/geekjapan/NDMS/issues/20) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | 4 種のラックを編集。デスクトップでチェーンへ Utility を追加し、ゲイン変更を取り消した。 | 入れ子の直接編集、子機器の制御と音の照合。 |
| [P20](https://github.com/geekjapan/NDMS/issues/21) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | 標準 AU と自作 VST2・VST3 の分離ホスト。Linux と Windows 用のワーカーを統合。 | 実製品、独立した編集窓、各 OS の復帰動作。 |
| [P21](https://github.com/geekjapan/NDMS/issues/22) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 1 万ノートの描画 p95 1.729 ms、確定 3.410 ms。 | 実画面の全操作と元版の交互測定。 |
| [P22](https://github.com/geekjapan/NDMS/issues/23) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 64 トラック × 8 シーンの更新 p95 0.380 ms、表示切替 1.731 ms。 | 接続中の Session と配線変更。 |
| [P23](https://github.com/geekjapan/NDMS/issues/24) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 設定とカタログの導入失敗、再試行、更新、組み込みへの復帰を検査。 | 実配布元、全翻訳と試聴の性能。 |
| [P24](https://github.com/geekjapan/NDMS/issues/25) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | 承認済みの合成入力で元版 339 名中 236 名を列挙。SDK 1.27.0 と TCP 35 テストを実行。 | 未公開 103 名。公開済みの全引数と実動作の照合。 |
| [P25](https://github.com/geekjapan/NDMS/issues/26) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | スクリプトの承認と一括 Undo。Mac と Linux で隔離できない場合の実行拒否を確認。 | Windows の隔離とスクリプト API 全件。 |
| [P26](https://github.com/geekjapan/NDMS/issues/27) | [baf8fe6](https://github.com/geekjapan/NDMS/commit/baf8fe6) | ローカルのペアリングと失効、リモートのノート、ペダル、トランスポートを検査。 | 実スマートフォンの往復と応答時間。 |
| [P27](https://github.com/geekjapan/NDMS/issues/28) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | 手引き検索、採譜と分離を検査。ローカル MLX モデルで Ask と Act を CLI から実行。 | 実モデルを使う GUI 全操作と性能。 |
| [P28](https://github.com/geekjapan/NDMS/issues/29) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | [Linux](linux.md) と [Windows](windows.md) の手順を掲載。クロスビルド・エミュレーションを区別した。 | Windows ネイティブ、各 OS の物理入出力と切断復旧。 |
| [P29](https://github.com/geekjapan/NDMS/issues/30) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | Mac arm64 で C と元版 .NET から各 1,264 関数を実行。レイアウト 53 件一致。C# 43 メソッドで 1,073 件合格。 | 追加の動作試験で未達あり。独自 5 公開名、他の OS と CPU、相対性能も要確認。 |
| [P30](https://github.com/geekjapan/NDMS/issues/31) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | Mac x64 の実行ファイルとライブラリをビルドし、Rosetta で基準 PCM を照合。別途 DMG と AppImage をローカル検査。 | 6 構成の実機、署名、配布経路と切り戻し。 |

## 編集、保存、復元

[e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) で[同じ合成入力](../../tools/history-check/README.md)を 20 組交互に測定した。単位は ms。初回は別集計。並行ビルドがある環境での観測値。

| 操作 | 固定版の中央値 | Rust の中央値 | Rust p95 | Rust 最大 | 性能判定 |
|---|---:|---:|---:|---:|---|
| 1,000 ノートを 1 拍移動 | 0.0286 | 0.1275 | 0.1608 | 0.2339 | FAIL |
| 確定と Undo 後の全ノート取得 | 0.0369 | 0.2111 | 0.2471 | 0.3168 | FAIL |
| 新規素材 10 MiB の保存 | 52.8277 | 33.8627 | 42.0526 | 46.7763 | PASS |
| 保存開始から元版での再読込まで | 62.1765 | 42.9836 | 52.5328 | 54.3541 | PASS |
| 100 版を一覧化 | 0.7022 | 0.4779 | 0.5430 | 0.5570 | PASS |
| 第 38 版を編集可能な複製に復元 | 66.1954 | 63.5419 | 74.3526 | 96.4593 | PASS |

絶対上限はすべて満たした。P05 の確定は元版の約 4.5 倍かかり、相対基準を超えた。別途、d985552 で名前に日本語と空白を含む複製を元版の ProjectStore で開いた。左右ピークは 257 と 513、8,192 フレームは基準 PCM とバイト単位で一致した。

## 定周期再生

[c10d1c7](https://github.com/geekjapan/NDMS/commit/c10d1c781e37dab483d8babc0c997e51ae4d08fb) の [定周期試験](../../tools/rt-check/README.md) を 48 kHz、128 フレーム、ステレオで実施。合成インパルスを含む 1 トラックを各 10 分、225,000 ブロックずつ繰り返した。出力機器は開いていない。

| 順序 | 処理 p99 (µs) | 処理最大 (ms) | 処理が 2.13 ms を超えた回数 | 次の予定時刻を過ぎた回数 |
|---|---:|---:|---:|---:|
| 1 固定版 | 59.750 | 9.239 | 12 | 2,838 |
| 2 Rust | 22.666 | 3.378 | 5 | 2,835 |
| 3 Rust | 27.666 | 4.212 | 8 | 2,674 |
| 4 固定版 | 85.666 | 10.993 | 15 | 2,888 |

全サンプルの最大差は 0。処理時間の最大値と開始遅延を含む期限判定は **FAIL**。別の 10 秒間の Rust 計測では、対象にした待機関数とファイル操作の呼び出しはともに 0 回だった。

### Mach のスケジューリング条件を固定した追加計測

[再現手順](../../tools/rt-check/README.md)の `mach-time-constraint` を使い、48 kHz、128 フレームで各区間を 10 分間測った。各欄は処理時間 p99（µs）。1 区間は 225,000 ブロック。期限の判定には処理の開始遅れを含める。

| 工程と版 | 元版 1 | Rust 1 | Rust 2 | 元版 2 | 完走と処理期限 |
|---|---:|---:|---:|---:|---|
| P09 · d985552 | 23.291 | 9.208 | 6.500 | 16.666 | PASS、超過 0 |
| P11 · 1c64643 | 62.875 | 68.916 | 78.875 | 92.958 | PASS、超過 0 |
| P12 · 0709b5a | 30.708 | 21.791 | 18.000 | 50.666 | FAIL、Rust 1 に 2 回、最大 4.902 ms |
| P13 · 0709b5a | 52.958 | 52.166 | 53.416 | 中断 | FAIL、元版 2 の 109,281 ブロック後に 1 周期以上の開始遅延 |
| P18 Utility · 0709b5a | 中断 | 中断 | 中断 | 中断 | FAIL、高負荷時に両版とも計測を完走できなかった |

P09、P11、P12 は各 90 万ブロックの PCM が一致した。両版で別途行った各 10 秒の計測で、監視対象の待機とファイル操作はともに 0 回。P13 と P18 の追加計測は完走していない。

同時ビルド中の e3a6b25 では、分離ホストのバッファ不足 2 回とソフトウェア出力の最大処理時間 2.651 ms が原因で追加試験 973 件中 2 件が失敗した。同一ソースで実行を分けた再試験は 973 件合格。実機の音切れは未測定。

## 実画面での確認

動画はアプリの表示だけを記録した無音の MP4。PCM の比較や機器の接続確認とは別に判定する。P21、P22 の表中の性能値は画面の表示装置を使わずに測った。

| 操作 | 画像 | 録画 | 観測した結果 |
|---|---|---|---|
| P08 · 8559845 | [Gain](p08-gain.png) | [終了を取り消す](p08-quit-cancel.mp4) | 未保存の変更を捨てずに編集を続けられた。 |
| P11 · e3a6b25 | [Return A への送信](p11-send.png) | [操作動画](p11-send.mp4) | 送信量を 0.15 から 0.42 にして Pre-fader を切り替えた。Undo 2 回で 0.15 に戻り、未保存表示が消えた。 |
| P13 · 4aeae20 | [アルペジエーター](p13-arp-625.png) | [操作動画](p13-arp.mp4) | Gate を 0.900 から 0.625 に変更し、Undo で戻した。 |
| P17 · 4aeae20 | [Volt](p17-volt.png) | [操作動画](p17-volt.mp4) | Synth から Volt に交換し、レベルを 0.850 から 0.475 に変更。2 回の Undo で音源も戻った。 |
| P18 · 4aeae20 | [Delay](p18-delay-fixed.png) | [操作動画](p18-delay-fixed.mp4) | Delay の Time L を 0.350 から 0.250 に変更。Undo で 0.350 に戻し、もう一度取り消して Delay を外した。 |
| P19 · e3a6b25 | [ラック内の Utility](p19-chain.png) | [操作動画](p19-chain.mp4) | チェーンの Gain を 0.000 から −4.500 に変更した。Undo で 0.000 に戻った。 |
| P21 · c28a8ed | [トリム](p21-trim.png) | [編集画面の切替](p21-views.mp4) | 左端を 1 から 1.125 に移し、長さが 8 から 7.875 になった。Undo で未保存表示が消えた。 |
| P22 · c28a8ed | [Session](p22-session.png)、[Modular](p22-modular.png) | [配線表示](p22-routing.mp4) | 音声機器を接続せず、同じプロジェクトの表示を切り替えた。 |
| P23 · c10d1c7 | [日本語設定](p23-settings.png) | [設定を変更](p23-settings.mp4) | キーの競合を拒否した。再起動後、割り当てた Cmd+K で名前変更を開始できた。 |
| P23 · 2f157c7 | [導入済み一覧](p23-installed.png) | [途中失敗](p23-install.mp4)、[再試行](p23-retry.mp4)、[更新](p23-upgrade.mp4)、[組み込みに戻す](p23-restore-skill.mp4) | ローカルの試験カタログで一部の取得に失敗し、他の変更も取り消された。再試行後に 3 件を 2.0 から 3.0 へ更新。再起動後も残り、試験スキルの削除で組み込み版に戻った。 |
| P24 · c10d1c7 | [MCP](p24-loopback.png) | [音量と Undo](p24-loopback.mp4) | 初期状態で待受なし。有効化後はループバックのみ。Python MCP SDK から 0.50 を 0.25 に変更し、範囲外の 7 を拒否、Undo 1 回で復元した。 |
| P25 · 2f157c7 | [校正用スクリプト](p25-script.png) | [実行と Undo](p25-script-undo.mp4) | 保存時には動作せず、承認・実行後にトラック名、音量、テンポが変化。Undo 1 回で 3 項目が戻り、承認を取り消すと実行できなくなった。 |
| P28 · 2f157c7 | [Linux x64](p28-linux-x64.png) | [Linux arm64](p28-linux-arm64.mp4) | Xvfb とソフトウェア描画で開き、新規作成、トラック追加と取り消しを確認。x64 はエミュレーション環境。 |

## 解析と外部クライアント

- [採譜とステム分離](../../tools/reference/analysis/README.md) では、48 kHz、10 秒の校正信号から両版が同じ MIDI 69 を 1 件検出した。4 ステムは各 480,000 フレーム。元版の PCM24 と保存後の Rust 版をデコードし、最大差は 2.3842 × 10⁻⁷ だった。モデル出力がフルスケールを超える場合があるため、保存前と保存後を分けて調べた。
- [C ABI の検査](../../tools/abi/README.md) では、固定版の C ヘッダーと変更していない `Nota.Engine.dll` から同じライブラリを呼ぶ。C と .NET で実際に呼んだ関数には重複がある。両者の件数は合算しない。
- [配布物](../../packaging/README.md) はローカルの動作確認用。署名、公証、外部公開、実機での更新と切り戻しは未実施。

## 元版クライアントの検証

[304da31](https://github.com/geekjapan/NDMS/commit/304da31) の macOS arm64 用ライブラリを使用した。固定版のヘッダーから呼ぶ C クライアントと、変更していない `Nota.Engine.dll` の双方で全 1,264 関数を呼び出し、53 構造体のサイズ・整列・オフセットを照合した。[独自の認可拡張 5 件](../../tools/abi/README.md)の証跡を加えた検査は PASS。公開名の完全一致だけを求める既定の検査は、この 5 件を余分な公開名として FAIL にする。

[元版 C# テスト](../../tools/abi/upstream_managed/README.md)を 1 メソッド 1 プロセスで実行し、指定したライブラリのロードを照合した。固定版は下表の全項目に合格。Rust の結果を分野ごとに示す。

| 分野 | メソッド数 | 合格 | 失敗 | 未到達 |
|---|---:|---:|---:|---:|
| 保存 | 3 | 48 | 0 | 0 |
| 履歴 | 14 | 124 | 0 | 0 |
| テンポ | 11 | 633 | 0 | 0 |
| 録音 | 15 | 268 | 0 | 0 |
| 配線 | 10 | 27 | 13 | 89 |
| デバイス編集 | 2 | 27 | 4 | 71 |
| ラック | 19 | 165 | 21 | 0 |
| クリップ編集 | 3 | 101 | 3 | 0 |

前半の 43 メソッドは 1,073 項目が合格した。この実行では MCP、画面、機器を含む 11 の対象を未実施として記録した。後半は検証用ドライバーの追加モードで同じライブラリを測定。9 メソッドが途中終了した。処理スレッド数の変更拒否、ラック内部の配線、マスターの変調、機器の複製、エンベロープ編集の差がある。全互換の判定は未達。

## MCP の公開範囲

[一覧の比較手順](../../tools/reference/mcp/README.md)で固定版 339 名のうち 236 名を承認済みの試験環境で確認。ツールセットと安全性の注釈の不一致は 0 件。未公開は 103 名。Python MCP SDK 1.27.0 で、合成データの読込・編集とホストへの要求を検査した。全 236 名の入出力について同じ結果が出るかは未検証。
