# Rust 版の検証記録

[ロードマップ](../roadmap.md) の各工程について、試した範囲と残る条件を記録する。合成データだけを使った。比較先は [Nota の固定版](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7)。特記のない実測は macOS arm64、Apple M4 Pro、Rust 1.95.0 の Release ビルドで行った。

[2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c74c6da13e7cd0cc2632dba4969d606cb6e) でワークスペースの整形検査と警告をエラーとして扱う Clippy が通過。通常テストは 693 件成功、29 件未実行。モデル、テスト用プラグイン、比較用の固定版を用意した Release の追加実行では 728 件成功、失敗・除外とも 0 件。テスト数はビルド構成で異なる。

## 工程ごとの到達点

完了を確認したのは P01〜P04。P05 以降は途中経過である。表のコミットはその行の測定対象を示す。合否は個別の試験について記録し、未実行の条件を含めて工程を閉じない。各工程のリンクに 10 件ずつの受け入れ条件がある。

| 工程 | 検証した版 | 確認した内容 | 判定の範囲・残る確認 |
|---|---|---|---|
| [P01](https://github.com/geekjapan/NDMS/issues/2) | [e759834](https://github.com/geekjapan/NDMS/commit/e759834) | 固定版のビルド、比較器の失敗検出、合成入力のハッシュを確認。 | 固定した v39 の入力が基準。 |
| [P02](https://github.com/geekjapan/NDMS/issues/3) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba) | 版番号なしと v1〜39 を開き、v40 を拒否。 | 各旧版の実保存例を集める。 |
| [P03](https://github.com/geekjapan/NDMS/issues/4) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba) | 拍、フレーム、拍子の変換を共通化。 | 基準の変換ケースを通過。 |
| [P04](https://github.com/geekjapan/NDMS/issues/5) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba) | 64、128、512 フレームで左右ピークと全 PCM が一致。 | 8,192 フレームの基準曲で検証。 |
| [P05](https://github.com/geekjapan/NDMS/issues/6) | [d985552](https://github.com/geekjapan/NDMS/commit/d985552) | 1,000 ノートの移動と Undo 後の全ノートを照合。 | FAIL。確定時間が元版比 15% 超。 |
| [P06](https://github.com/geekjapan/NDMS/issues/7) | [d985552](https://github.com/geekjapan/NDMS/commit/d985552) | Unicode の別名で保存。元版で `extraProbe=7` と全 PCM を再確認。 | 旧版で保存した実例の往復。 |
| [P07](https://github.com/geekjapan/NDMS/issues/8) | [d985552](https://github.com/geekjapan/NDMS/commit/d985552) | 100 版中の第 38 版を別名復元。旧版だけが参照する音源と親を照合。 | 復旧中の全中断点と未保存表示。 |
| [P08](https://github.com/geekjapan/NDMS/issues/9) | [8559845](https://github.com/geekjapan/NDMS/commit/8559845) | Mac で Gain を変更し、別名保存、WAV 出力、終了キャンセルを確認。 | 日本語 IME の変換途中と読み上げ。 |
| [P09](https://github.com/geekjapan/NDMS/issues/10) | [c10d1c7](https://github.com/geekjapan/NDMS/commit/c10d1c7) | 一定周期で 10 分ずつ 4 回の再生を比較。 | FAIL。処理・スケジュールの超過あり。 |
| [P10](https://github.com/geekjapan/NDMS/issues/11) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | CoreAudio の無音出力と専用の CoreMIDI 接続で検証。 | 外部機器の往復、抜き差し、音出し。 |
| [P11](https://github.com/geekjapan/NDMS/issues/12) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 配線、遅延補償、オートメーションを検査。256 ブロックのミックスは p99 22.542 µs。 | 実機の連続負荷と全配線。 |
| [P12](https://github.com/geekjapan/NDMS/issues/13) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | MIDI と Session の発火位置、停止、追従を検査。 | 演奏中の発火と録音の組合せ。 |
| [P13](https://github.com/geekjapan/NDMS/issues/14) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | MIDI 効果と 16 声 Synth の 320 ブロックは p99 37.541 µs。 | 演奏機器を使う比較。 |
| [P14](https://github.com/geekjapan/NDMS/issues/15) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 合成入力でパンチ、ループテイク、異常終了後の復元を検査。 | 実マイクと多入力の連続録音。 |
| [P15](https://github.com/geekjapan/NDMS/issues/16) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | WAV・FLAC・MP3 取込、ワープ、クリップ編集を検査。[ワープの比較](../../crates/clip/tests/warp-reference.md) | 長尺ファイルと実機負荷。 |
| [P16](https://github.com/geekjapan/NDMS/issues/17) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | ミックス、範囲、ステム、正規化、ディザー、圧縮形式の再取込を検査。 | 全形式の長時間比較。 |
| [P17](https://github.com/geekjapan/NDMS/issues/18) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 内蔵音源の固定プリセットと合成 MIDI で出力を比較。 | 全プリセットと音色編集の網羅。 |
| [P18](https://github.com/geekjapan/NDMS/issues/19) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | エフェクトのインパルス応答、状態復元、サイドチェインを検査。 | Fusion の一部は波形差・処理時間が未達。 |
| [P19](https://github.com/geekjapan/NDMS/issues/20) | [92e30d8](https://github.com/geekjapan/NDMS/commit/92e30d8) | ラックを持つ v24、v25 の試験例を v39 で再読込。状態と PCM を照合。 | 任意の深さでの編集と外部プラグイン。 |
| [P20](https://github.com/geekjapan/NDMS/issues/21) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | Apple 標準 AU と自作 VST2・VST3 を個別の子プロセスで確認。 | 各 OS の実製品、窓、クラッシュ復帰。 |
| [P21](https://github.com/geekjapan/NDMS/issues/22) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 1 万ノートの描画 p95 1.729 ms、確定 3.410 ms。 | 実画面の全操作と元版の交互測定。 |
| [P22](https://github.com/geekjapan/NDMS/issues/23) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 64 トラック × 8 シーンの更新 p95 0.380 ms、表示切替 1.731 ms。 | 接続中の Session と配線変更。 |
| [P23](https://github.com/geekjapan/NDMS/issues/24) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 設定とカタログの導入失敗、再試行、更新、組み込みへの復帰を検査。 | 実配布元、全翻訳と試聴の性能。 |
| [P24](https://github.com/geekjapan/NDMS/issues/25) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | ループバック限定で SDK からの編集、入力拒否、Undo を確認。 | 元版の 339 ツールすべてとの照合。 |
| [P25](https://github.com/geekjapan/NDMS/issues/26) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | 承認、3 操作の一括 Undo、承認取消、子プロセスの停止を確認。 | スクリプト API 全件と他 OS の隔離。 |
| [P26](https://github.com/geekjapan/NDMS/issues/27) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | ローカル接続でペアリング、権限、切断時の解放、失効を検査。 | 実スマートフォンの往復と応答時間。 |
| [P27](https://github.com/geekjapan/NDMS/issues/28) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | マニュアル検索、提案の採否、実モデルによる採譜・分離を検査。 | ローカル対話モデルの実推論と負荷。 |
| [P28](https://github.com/geekjapan/NDMS/issues/29) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | Linux の 2 CPU でソフトウェア描画と基準 PCM。Windows GNU x64 はリンクまで。 | Windows 実行、両 OS の実機入出力。 |
| [P29](https://github.com/geekjapan/NDMS/issues/30) | [c66cf3d](https://github.com/geekjapan/NDMS/commit/c66cf3d) | macOS arm64 の公開名 985、C 935、変更していない .NET 591、レイアウト 36。 | FAIL。1,264 関数と 53 構造体の一部が未検証。 |
| [P30](https://github.com/geekjapan/NDMS/issues/31) | [2f157c7](https://github.com/geekjapan/NDMS/commit/2f157c7) | ローカルの Mac 用 DMG と Linux 用 AppImage の内容と基準 PCM を検査。 | 6 構成の実機、署名、更新と切り戻し。 |

## 編集、保存、復元

[d985552](https://github.com/geekjapan/NDMS/commit/d985552ebde587e9046ad80615be7025961ceb98) で [同じ合成素材を交互に 20 組測定](../../tools/history-check/README.md) した。初回は別に記録し、表の単位は ms。各組で結果の照合にも成功した。テストは Session、Storage、History の 93 件と CLI の 9 件を Release で実行した。

| 操作 | 固定版の中央値 | Rust の中央値 | Rust p95 | Rust 最大 | 性能判定 |
|---|---:|---:|---:|---:|---|
| 1,000 ノートを 1 拍移動 | 0.0197 | 0.2023 | 0.2266 | 0.2268 | FAIL |
| 確定と Undo 後の全ノート取得 | 0.0275 | 0.2571 | 0.2788 | 0.2788 | FAIL |
| 新規素材 10 MiB の保存 | 37.743 | 33.166 | 37.347 | 38.164 | PASS |
| 保存開始から元版での再読込まで | 44.836 | 40.637 | 46.710 | 47.026 | PASS |
| 100 版を一覧化 | 0.634 | 0.416 | 0.512 | 0.957 | PASS |
| 第 38 版を編集可能な複製に復元 | 50.793 | 47.314 | 54.012 | 57.235 | PASS |

全操作とも絶対上限内。P05 の確定は元版と比べて約 10 倍かかり、15% の悪化までとする比較条件を超えた。P06 では別途、名前に日本語と空白を含む複製を元版の ProjectStore で開いた。左右ピークは 257 と 513、8,192 フレームは基準 PCM とバイト単位で一致した。

## 定周期再生

[c10d1c7](https://github.com/geekjapan/NDMS/commit/c10d1c781e37dab483d8babc0c997e51ae4d08fb) の [定周期試験](../../tools/rt-check/README.md) を 48 kHz、128 フレーム、ステレオで実施。合成インパルスを含む 1 トラックを各 10 分、225,000 ブロックずつ繰り返した。出力機器は開いていない。

| 順序 | 処理 p99 (µs) | 処理最大 (ms) | 処理が 2.13 ms を超えた回数 | 次の予定時刻を過ぎた回数 |
|---|---:|---:|---:|---:|
| 1 固定版 | 59.750 | 9.239 | 12 | 2,838 |
| 2 Rust | 22.666 | 3.378 | 5 | 2,835 |
| 3 Rust | 27.666 | 4.212 | 8 | 2,674 |
| 4 固定版 | 85.666 | 10.993 | 15 | 2,888 |

全サンプルの最大差は 0。処理時間の最大値と開始遅延を含む期限判定は **FAIL**。別の 10 秒間の Rust 計測では、対象にした待機関数とファイル操作の呼び出しはともに 0 回だった。

## 実画面での確認

動画はアプリの表示だけを記録した無音の MP4。PCM の比較や機器の接続確認とは別に判定する。P21、P22 の表中の性能値は画面の表示装置を使わずに測った。

| 操作 | 画像 | 録画 | 観測した結果 |
|---|---|---|---|
| P08 · 8559845 | [Gain](p08-gain.png) | [終了を取り消す](p08-quit-cancel.mp4) | 未保存の変更を捨てずに編集を続けられた。 |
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
