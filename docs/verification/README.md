# Rust 版の検証記録

[ロードマップ](../roadmap.md) の各工程について、試した範囲と残る条件を記録する。合成データだけを使った。比較先は [Nota の固定版](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7)。特記のない実測は macOS arm64、Apple M4 Pro、Rust 1.95.0 の Release ビルドで行った。

[c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) でワークスペースの整形、警告をエラー扱いにした Clippy、Release ビルドが通過した。Clippy は通常構成に加え、デスクトップと MCP の `local-models` 構成でも実行した。通常のテストは 1,205 件合格、失敗 0 件、条件付きの 44 件は未実施。

[元版クライアントの検証](#元版クライアントの検証)では、固定版の C# テスト 220 メソッド、計 4,071 項目を両方のエンジンで確認した。時間制限を超えた 2 項目は再測定の結果と併記した。GUI を開く試験や実機での入出力は含めていない。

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
| [P11](https://github.com/geekjapan/NDMS/issues/12) | [c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) | 元版の配線試験 10 メソッド、129 項目が一致。サイドチェインを含む。 | 最新の配線と補償を使った定周期再生。 |
| [P12](https://github.com/geekjapan/NDMS/issues/13) | [c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) | 楽器のバイパス中も、送り先でノートを鳴らして解放する。Session の録音、停止、ループを照合。 | 0709b5a の定周期試験で Rust に期限超過 2 回。再計測が必要。 |
| [P13](https://github.com/geekjapan/NDMS/issues/14) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | MIDI 効果のパラメーターとラックマクロをオートメーションで駆動。発音位置とコールバックの割当を検査。 | 対象外のパラメーターと定周期試験の再測定。 |
| [P14](https://github.com/geekjapan/NDMS/issues/15) | [c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) | 元版の録音試験 15 メソッド、268 項目を照合。合成入力でテイク長、録り直しと Undo を検査。 | 校正済みの物理ループバック、長時間の実機録音。 |
| [P15](https://github.com/geekjapan/NDMS/issues/16) | [c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) | ディスク読込とメモリ読込でワープとループを検査。Unicode 名の音声取込を元版と照合。 | 長尺素材と実機でのストリーミング負荷。 |
| [P16](https://github.com/geekjapan/NDMS/issues/17) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | ミックス、範囲、ステム、正規化、ディザー、圧縮形式の再取込を検査。 | 全形式の長時間比較。 |
| [P17](https://github.com/geekjapan/NDMS/issues/18) | [36fc70f](https://github.com/geekjapan/NDMS/commit/36fc70fa82d42a188471e34c2fc2332f36aad4bf) | [ドラム 400 パッドと Mosaic 192 音](https://github.com/geekjapan/NDMS/issues/18#issuecomment-8100270941)の PCM が指定の量子化で一致。 | 全プリセットの連続演奏と実画面の比較。 |
| [P18](https://github.com/geekjapan/NDMS/issues/19) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | 固定版の信号、状態復元、反応と自動化を Release 追加試験で検査。 | Fusion の残る波形差と長時間比較。 |
| [P19](https://github.com/geekjapan/NDMS/issues/20) | [c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) | 元版のラック試験 19 メソッド、186 項目が一致。 | 入れ子の直接編集、子機器の制御と音の照合。 |
| [P20](https://github.com/geekjapan/NDMS/issues/21) | [c5db3a6](https://github.com/geekjapan/NDMS/commit/c5db3a60e01db38fd07a0c0d2b74794e04dfd586) | 自作の VST3 を Linux arm64 と Wine x64 の分離ホストで処理。承認時と拒否時の PCM を検査。 | 実製品、独立した編集窓、各 OS の復帰動作。 |
| [P21](https://github.com/geekjapan/NDMS/issues/22) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 1 万ノートの描画 p95 1.729 ms、確定 3.410 ms。 | 実画面の全操作と元版の交互測定。 |
| [P22](https://github.com/geekjapan/NDMS/issues/23) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 64 トラック × 8 シーンの更新 p95 0.380 ms、表示切替 1.731 ms。 | 接続中の Session と配線変更。 |
| [P23](https://github.com/geekjapan/NDMS/issues/24) | [36fc70f](https://github.com/geekjapan/NDMS/commit/36fc70fa82d42a188471e34c2fc2332f36aad4bf) | 組み込みプリセット 1,406 件とサンプラーの編集・保存を検査。 | 実配布元、全翻訳と試聴の性能。 |
| [P24](https://github.com/geekjapan/NDMS/issues/25) | [36fc70f](https://github.com/geekjapan/NDMS/commit/36fc70fa82d42a188471e34c2fc2332f36aad4bf) | [MCP の公開範囲](#mcp-の公開範囲)で全 339 名を確認。TCP 82 件と Python SDK 1.27.0 の 3 件を実行。 | スキーマの差と全ツールの編集・取消結果の照合。 |
| [P25](https://github.com/geekjapan/NDMS/issues/26) | [304da31](https://github.com/geekjapan/NDMS/commit/304da31) | スクリプトの承認と一括 Undo。Mac と Linux で隔離できない場合の実行拒否を確認。 | Windows の隔離とスクリプト API 全件。 |
| [P26](https://github.com/geekjapan/NDMS/issues/27) | [baf8fe6](https://github.com/geekjapan/NDMS/commit/baf8fe6) | ローカルのペアリングと失効、リモートのノート、ペダル、トランスポートを検査。 | 実スマートフォンの往復と応答時間。 |
| [P27](https://github.com/geekjapan/NDMS/issues/28) | [e3a6b25](https://github.com/geekjapan/NDMS/commit/e3a6b25) | 手引き検索、採譜と分離を検査。ローカル MLX モデルで Ask と Act を CLI から実行。 | 実モデルを使う GUI 全操作と性能。 |
| [P28](https://github.com/geekjapan/NDMS/issues/29) | [c5db3a6](https://github.com/geekjapan/NDMS/commit/c5db3a60e01db38fd07a0c0d2b74794e04dfd586) | [Linux](linux.md) と [Windows](windows.md) の手順を掲載。Wine 上の途中実行で 1 件失敗し、再実行は 10 件合格。 | Windows ネイティブ、各 OS の物理入出力と切断復旧。 |
| [P29](https://github.com/geekjapan/NDMS/issues/30) | [c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) | Mac arm64 で固定版の 1,264 関数の宣言と 53 構造体を照合。C# の比較は計 4,071 項目。 | 実行時に片側のみ 3 件、未実施 8 件。独自 5 公開名、他の OS と CPU、相対性能。 |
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

[c8eb6b9](https://github.com/geekjapan/NDMS/commit/c8eb6b932271d284537d9648f6e0e457fb256505) の macOS arm64 用ライブラリを検査した。固定版の C 宣言 1,264 件と元の `Nota.Engine.dll` のインポート 1,264 件に欠落はなく、53 構造体のサイズ、整列、オフセットが一致した。実際に C と .NET の両方から確認できたのは 1,253 件。片側の実行だけを確認したものが 3 件、未実施が 8 件ある。編集窓を開く 3 グループはこの実行では除外した。

バイナリが公開する 1,269 関数のうち、[NDMS の認可拡張 5 件](../../tools/abi/README.md)は個別に確認した。固定版と公開名が完全に一致するかの判定は失敗となる。拡張を区別した場合も、実行を確認できなかった項目が残るため総合判定は `complete: false`、終了コードは 1 である。

[元版 C# テストの手順](../../tools/abi/upstream_managed/README.md)に従い、1 メソッド 1 プロセスで起動し、指定したライブラリの読込を確認した。次の表は同じ Rust ライブラリで比較した結果。最後の行は再実行分を示す。

| 実行モード | 分野 | メソッド数 | 固定版の合格数 | Rust の合格数 |
|---|---|---:|---:|---:|
| 既定 | 保存、履歴、テンポ、録音 | 43 | 1,073 | 1,073 |
| `--extra` | 配線、機器編集、ラック、クリップ編集 | 34 | 521 | 521 |
| `--full-project` | 元のテストプロジェクトから選んだ楽器、MIDI、Session、MCP などの追加試験 | 143 | 2,477 | 2,477 |

初回の追加試験では両側とも 2,476 項目に合格し、異なる 1 項目が時間制限を超えた。固定版の MIDI コントローラー試験で最長 16,216 µs（上限 5,333 µs）、Rust の Twin プリセット適用で最長 62.9 ms（上限 50 ms）だった。対象を含む 4 メソッド、184 項目を個別に再実行し、両側で全項目が通った。さらに `--full-project` の全 143 メソッドを再実行し、上表の結果を得た。時間制限は変えていない。負荷が高い状況での再現性は引き続き調べる。

## MCP の公開範囲

[36fc70f](https://github.com/geekjapan/NDMS/commit/36fc70fa82d42a188471e34c2fc2332f36aad4bf) の承認済み合成プロジェクトで[一覧の比較手順](../../tools/reference/mcp/README.md)を実行した。固定版の静的ツール名 339 件が揃い、ツールセットと注釈の差は 0 件だった。[TCP と SDK からの試験](https://github.com/geekjapan/NDMS/issues/25#issuecomment-8100271445)には合成データを使った。全件の引数、実行結果、Undo が同じかは個別に照合する必要がある。
