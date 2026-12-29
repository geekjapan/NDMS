# Rust 版の検証記録

[移植範囲の調査](port/README.md) に、原作の本番コード400地点の比較と、機能別の293項目の照合結果を記録した。調査時のコミット、根拠、残件、再集計の手順を確認できる。

[元版の機能別の検証記録](features.md)では、[c800262](https://github.com/geekjapan/NDMS/commit/c800262cd497cffd19e78310fb2007a1d760940e) と元版の 293 項目を照合した。54 項目で一致を確認し、63 項目に差があった。155 項目は確認が不十分で、21 項目は機材やモデルなどの前提がそろっていない。表から参照できる試験は重複を除いて 1,061 件。

[ロードマップ](../roadmap.md) の実操作は [300 件の試験一覧](operations.md) で確認できる。合成データだけを使った。比較先は [Nota の固定版](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7)。特記のない実測は macOS arm64、Apple M4 Pro、Rust 1.95.0 の Release ビルドで行った。

[今回の検証記録](https://github.com/geekjapan/NDMS/issues/1#issuecomment-8168030815) では、[c800262](https://github.com/geekjapan/NDMS/commit/c800262cd497cffd19e78310fb2007a1d760940e) の macOS arm64 で通常試験 3,830 件が成功し、失敗は 0 件だった。通常実行から外れた 160 件のうち、隔離したスクリプト試験 50 件を別に確認した。同じ製品コードのリリース構成で重点試験 18 件が通った。元版の呼び出し元から両実装で 280 メソッドを実行し、それぞれ 4,618 件の検査が通った。対象外の 26 メソッドは合格に含めていない。

同じ c800262 の Linux arm64 では、基本の 17 組が通った。仮想画面では、模擬 VST2 と VST3 の編集窓の操作、閉じた後の再表示、ほかの窓に隠れた VST3 のプレビューを確認した。承認したスクリプトからの試聴も通った。

Windows x64 向けの同一バイナリを Wine で 3 回試した。基本の 16 組のうち、初回は模擬音源で音声が 1 回間に合わず、次はエフェクトをまとめる試験が引数エラーで失敗した。3 回目は 16 組とも通った。発生条件は未確定。別に行ったスクリプト試聴は承認段階で失敗した。Wine では Windows の隔離機能を検証できず、ワーカー起動前に拒否することを[専用試験](https://github.com/geekjapan/NDMS/blob/c800262cd497cffd19e78310fb2007a1d760940e/apps/script-host/tests/windows.rs#L56)で確認した。Windows 実機での試聴は未確認。

以前の版では並行ビルド中にプラグインの音声処理試験が 2 回失敗した。同じ実行ファイルを単独で 2 回走らせると全件成功した。[負荷条件と再試験の記録](https://github.com/geekjapan/NDMS/issues/1#issuecomment-8159600828) を残している。

[4b405bf](https://github.com/geekjapan/NDMS/commit/4b405bffa2a327d06c688af1371cdc91a8ea41f0) で macOS arm64 の通常テストが 3,221 件成功、0 件失敗、133 件除外。整形検査、Clippy、リリース構成の重点試験 18 件も通過した。Linux arm64 の X11 と Wine 上の Windows x64 で、新着情報の表示中にウィンドウを閉じると終了できることを仮想画面で確認した。物理機器や Windows 実機での操作は別に確認する。

[a8bc9ab](https://github.com/geekjapan/NDMS/commit/a8bc9abe26d16d46befc30ce18a472d9b8946a50) では、最初の実行でスクリプトのリスナー試験が制限時間を超えた（3,263 件成功、1 件失敗）。同じ試験を 5 回、同じテストバイナリで通した後、コードを変えずに全体を再実行し、3,264 件成功、0 件失敗、133 件除外。リリース構成の重点試験も 18 件成功した。

[元版クライアントの検証](#元版クライアントの検証)では、同じライブラリで固定版の C# 試験 280 メソッド、計 4,618 項目を両エンジンで確認した。この試験群からは物理入出力や一部の画面操作を除いた。C と .NET の関数ごとの試験では、編集窓の開閉も含む 1,264 関数を実行した。

## ローカルモデルによる編集と取り消し

[4b405bf](https://github.com/geekjapan/NDMS/commit/4b405bffa2a327d06c688af1371cdc91a8ea41f0) と[対象試験](https://github.com/geekjapan/NDMS/blob/4b405bffa2a327d06c688af1371cdc91a8ea41f0/apps/desktop/src/connections/assistant.rs#L769)および Assistant の処理が同じ開発ビルドを使った。合成した曲のテンポとトラック名に試行ごとの値を指定し、Mac 上の 30B 量子化モデルで 1 回だけ提案を生成した。ループバックの OpenAI 互換接続を使い、生成に 5.985 秒かかった。プレビューで変更が 2 件あり、確定前は元の曲に変更がないこと、確定後の 1 回の Undo でマニフェストが一致し、余分な履歴が残らないことを確認した。[P27.04 の記録](https://github.com/geekjapan/NDMS/issues/28#issuecomment-8146889281)は実曲や他モデルの品質評価を含まない。

## Mac 用 DMG の照合

[ソースと実行ファイルの版 a8bc9ab](https://github.com/geekjapan/NDMS/commit/a8bc9abe26d16d46befc30ce18a472d9b8946a50) からローカルで DMG を作成した。x86_64 版では `LC_VERSION_MIN_MACOSX` を読み取れるように組み立て側の検査を修正した。両方を読み取り専用でマウントし、同梱された 5 本の実行ファイルの CPU と動的依存を照合した。旧エンジンと .NET の動的依存は見つからなかった。

| 対象 | 実行環境 | 目録のファイル | Cargo 依存 | 告知ファイル | DMG の SHA-256 |
|---|---|---:|---:|---:|---|
| arm64 | Apple M4 Pro | 562 | 318 | 553 | `7c525c536d0db7f6147e8a8c375e0ab8ec3001c1c056093cd61ce3cfd346b155` |
| x86_64 | 同じ Mac 上の Rosetta | 564 | 319 | 555 | `f18f068ef980e4d0b4474b305ee29856f3a331bd2ce2d9cb7477c64771a19175` |

両版でデスクトップと CLI の版を確認し、[基準曲の試験](../../tools/package/check_project.py)を実行した。x86_64 では Rosetta 上で両実行ファイルを個別に起動し、同じ編集・復元処理を呼び出した。トラック名を変えて 2 回別名保存し、履歴の親の版を別コピーに復元した。原本の内容は不変。原本、最新版、復元版をそれぞれ 128、64、512 フレーム単位で書き出し、各 8,192 フレームの最大絶対差は固定版と比べて 0 だった。

[Apple Low Pass の試験](https://github.com/geekjapan/NDMS/blob/a8bc9abe26d16d46befc30ce18a472d9b8946a50/apps/plugin-host/tests/stock_au.rs) で、DMG 内のスキャナーとホストを指定した。スキャン、サンプルレート、状態の保存と復元、パラメーターの適用、無効な状態の拒否、オフライン用の設定を使えない場合の処理が各 6 件成功した。編集窓の試験は実施していない。

**この版の P30.09 は未達。** 両版ともフォント 4 件とスキル資料 142 件が一致した。`dispatch 0.2.0` の告知ファイルが未収録で、残る依存の告知も配布条件の確認が必要。ビルド来歴、対応ソースの提供、公開更新先の証拠が残る。署名・公証、クリーン環境での初回起動、実機での録音と再生、Intel Mac での実行、下限 OS は未確認。DMG は公開していない。

## 配布対象ごとの検証状況

[69655da](https://github.com/geekjapan/NDMS/commit/69655da539d103f2557360b570ce9a0ea4c5d830) と同一ソースで作成した 3 構成について、配布物、同梱物、試験曲の復元を示す計 9 件の記録を [集計ツール](../../tools/package/check_rollup.py) で照合した。いずれも 8,192 フレームの比較で最大絶対誤差は 0 だった。Linux はコンテナで動かし、x86_64 はエミュレーションを使った。

| 構成 | 試験曲の最大絶対誤差 | 内容確認が残る Cargo 依存の告知 |
|---|---:|---:|
| macOS arm64 | 0 | 331 |
| Linux aarch64 | 0 | 391 |
| Linux x86_64 | 0 | 392 |

[P30.10 の集計結果](https://github.com/geekjapan/NDMS/issues/1#issuecomment-8166508477) は `UNRESOLVED`。同じ版での Intel Mac および Windows MSVC 2 構成の配布記録、Linux の Nix 出力との対応、全 6 構成での実機記録が不足している。P30.09 は告知内容の照合、依存を含む対応ソースの提供、公開更新先の確認も残る。

## 同じソースから作った DMG と AppImage

[1136b3d](https://github.com/geekjapan/NDMS/commit/1136b3dfed340c8fb800a421dd9f3ec6f880fbbc) のクリーンな Git アーカイブから、Rust 1.95.0 で [5 本の実行ファイルをビルド](https://github.com/geekjapan/NDMS/blob/1136b3dfed340c8fb800a421dd9f3ec6f880fbbc/tools/package/source_build.py)した。4 構成で同梱したソースは 2,434 ファイル。アーカイブの SHA-256 は `0e578b0325f154a52ad80d47da3e6f0157d326a3b2bd0c36a48e034a109931ec` で一致した。

| 配布物 | 目録のファイル | Cargo 依存 | 告知ファイル | 配布物の SHA-256 |
|---|---:|---:|---:|---|
| macOS arm64 DMG | 564 | 318 | 554 | `47d500195ededdf5eedeaf8c49ea61323124960a2f7f624fc29b2f096ae73bb0` |
| macOS x86_64 DMG | 566 | 319 | 556 | `c88df417cbc56c1d45764ed44bc9de8e38900cd24703795537296731f7d2e602` |
| Linux aarch64 AppImage | 673 | 379 | 660 | `1b4c2f56de9849347d14de6777360b13d8033fb4cd9d1f44aaeaef11a2b23caa` |
| Linux x86_64 AppImage | 675 | 380 | 662 | `8e36e43cf54e11f4b079ade6d6f64bdfba465a7be31248fdfee97b337027b9c7` |

- Mac は DMG を読み取り専用でマウントした。arm64 は Apple Silicon、x86_64 は Rosetta で CLI とデスクトップの版を確認し、試験後にマウントを解除した。前節の AU の実績は別の版による。
- Linux はネットワークと音声機器を切り離したコンテナの一般ユーザーで、AppImage を展開実行した。x86_64 の起動にはエミュレーションを使用。両方で Xvfb 上の起動と終了、合成 VST2 と VST3 の編集窓、インパルスの WAV への書き出しを確認した。5 本の実行ファイルが要求した GLIBC シンボルの最高バージョンは 2.35。FUSE による起動と実機録音は未確認。
- 4 構成とも [v39 の基準曲](../../tests/reference)を 2 回別名保存し、履歴の親を復元した。原本は不変。原本、最新版、復元版をそれぞれ 128、64、512 フレーム単位で 8,192 フレーム書き出し、固定版の PCM と比べた最大絶対差はすべて 0。
- 最初の Linux 集計では、未解決項目のキーに個別の配布条件名を期待したため、検証用スクリプトの表明が失敗した。保存したレポートで分類と内訳を再照合した。展開したままの `squashfs-root` を対象とした最初の履歴検査ではディレクトリ名の検査で停止した。同じ展開内容を所定の `NDMS.AppDir` に複製して再実施した。

**P30.09 は未達。** [照合ツール](../../tools/package/check_distribution.py)は 4 構成で終了コード 2 を返した。フォント 4 件、スキル資料 142 件、ビルド時に記録した実行ファイル 5 本が一致した。Mac の [dispatch 置換実装](../../crates/dispatch-main/NOTICE)を含め、告知ファイルがない依存は 0 件。各告知の内容、依存を含む対応ソースの提供、公開更新先の確認が残る。Windows のインストーラー 2 構成は未検査。署名・公証や一般公開は行っていない。

### Linux の Nix パッケージ

[Nix の試験記録](https://github.com/geekjapan/NDMS/issues/31#issuecomment-8152022340)も参照。aarch64 は [3507472](https://github.com/geekjapan/NDMS/commit/350747245589ac7988c0117bde2d93e1a8e1a5dc)、x86_64 は Mac 専用試験と録音試験の合成入力の選択が異なる先行ツリーでビルドした。両環境でパッケージと `checks.<system>.project` を実行し、履歴復元と基準音の照合に成功した。Xvfb で起動・終了、WAV 出力、合成 VST2・VST3 の編集窓も確認した。これらは上の AppImage と版が異なる。

## 工程ごとの到達点

完了を確認したのは P01〜P04。P05 以降は途中経過である。表のコミットはその行の測定対象を示す。合否は個別の試験について記録し、未実行の条件を含めて工程を閉じない。各工程のリンクに 10 件ずつの受け入れ条件がある。

| 工程 | 検証した版 | 確認した内容 | 判定の範囲・残る確認 |
|---|---|---|---|
| [P01](https://github.com/geekjapan/NDMS/issues/2) | [e759834](https://github.com/geekjapan/NDMS/commit/e75983427312f8fd2ed551a74b9d64342deee666) | 固定版のビルド、比較器の失敗検出、合成入力のハッシュを確認。 | 固定した v39 の入力が基準。 |
| [P02](https://github.com/geekjapan/NDMS/issues/3) | [90cec27](https://github.com/geekjapan/NDMS/commit/90cec27a91e617a7f9dff42b1c1b5c34c865f5d7) | 版番号なしと v1〜39 を開き、v40 を拒否。v33 の空のマスター出力と v5 のワープを変換。 | 実際の保存処理で作った 21 形式の検証範囲は [P06](#編集保存復元) を参照。 |
| [P03](https://github.com/geekjapan/NDMS/issues/4) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba707b754185d4415af11fe930cd2297e57) | 拍、フレーム、拍子の変換を共通化。 | 基準の変換ケースを通過。 |
| [P04](https://github.com/geekjapan/NDMS/issues/5) | [49c91ba](https://github.com/geekjapan/NDMS/commit/49c91ba707b754185d4415af11fe930cd2297e57) | 64、128、512 フレームで左右ピークと全 PCM が一致。 | 8,192 フレームの基準曲で検証。 |
| [P05](https://github.com/geekjapan/NDMS/issues/6) | [7aa9e1d](https://github.com/geekjapan/NDMS/commit/7aa9e1d008d0602f25494bde513a0e212adc7529) | 1,000 ノートを 1 拍移動し、確定後と Undo 後に全音の時刻、長さ、ピッチ、ベロシティを照合。 | 確定と Undo は絶対上限内。入力準備だけで固定版比 46.3% 増。生の JSON 値を取得する経路は別計測。 |
| [P06](https://github.com/geekjapan/NDMS/issues/7) | [7aa9e1d](https://github.com/geekjapan/NDMS/commit/7aa9e1d008d0602f25494bde513a0e212adc7529)・[cf3e8d9](https://github.com/geekjapan/NDMS/commit/cf3e8d973926562da2cf5cf12ad58243b59f7f8f)・[51cfe14](https://github.com/geekjapan/NDMS/commit/51cfe144e9961831e01517763ea95109783bdccb) | 21 形式の別名保存と固定版での再読込。元版で再生した基準曲の PCM と未知キーが一致。機器の対応付けが曖昧なら保存を拒否。 | v1〜17 と v36 の実保存例、旧ネイティブ音源、Windows での既存コピーへの保存。 |
| [P07](https://github.com/geekjapan/NDMS/issues/8) | [7aa9e1d](https://github.com/geekjapan/NDMS/commit/7aa9e1d008d0602f25494bde513a0e212adc7529)・[cf3e8d9](https://github.com/geekjapan/NDMS/commit/cf3e8d973926562da2cf5cf12ad58243b59f7f8f)・[51cfe14](https://github.com/geekjapan/NDMS/commit/51cfe144e9961831e01517763ea95109783bdccb) | 100 版から第 38 版を復元。実際の 30 秒周期で自動保存後に強制終了。保存中断時の本文とマニフェスト、正常終了後の復旧候補を検査。 | Linux の仮想画面は統合前のビルド。各 OS の実機での強制終了、復旧失敗時の通知。 |
| [P08](https://github.com/geekjapan/NDMS/issues/9) | [12e48c0](https://github.com/geekjapan/NDMS/commit/12e48c0511c269787377d89169bc87822f83a5e5) | Linux X11 で Mozc の変換と確定、Orca によるゲインの読取を確認。100 トラックの[クリックから描画まで](linux.md#100-トラックの入力と描画)は p95 38.23 ms。 | CPU を 2 個分に制限すると 98.37 ms で上限超過。実機の複数画面と他 OS の確認が残る。 |
| [P09](https://github.com/geekjapan/NDMS/issues/10) | [5dab754](https://github.com/geekjapan/NDMS/commit/5dab7548841731170b7c529d39c2a2a1e2b0895b) | 定周期再生の 4 区間、計 90 万ブロックで PCM 一致。Mach の時間制約を付けた計測で期限超過 0。 | 通常のスケジューリングで発生した超過と実出力の切り分け。 |
| [P10](https://github.com/geekjapan/NDMS/issues/11) | [cf6caa8](https://github.com/geekjapan/NDMS/commit/cf6caa82b676dde18e19a697e85ff2747b601d53) | CoreAudio の無音出力と、仮想 CoreMIDI の 16 チャンネルでイベントの順序と欠落通知を確認。 | 外部機器の往復、抜き差し、音出し。 |
| [P11](https://github.com/geekjapan/NDMS/issues/12) | [5dab754](https://github.com/geekjapan/NDMS/commit/5dab7548841731170b7c529d39c2a2a1e2b0895b) | 32 トラックと 4 系統のリターンを確認。元版と Rust 版で各 2 回、合計 90 万ブロックを処理し、期限超過は 0 件。 | 実機負荷と外部プラグインを含む遅延補償。 |
| [P12](https://github.com/geekjapan/NDMS/issues/13) | [30eed58](https://github.com/geekjapan/NDMS/commit/30eed58c0fde6fb76b07b57f47454a0ada03a544)・[90cec27](https://github.com/geekjapan/NDMS/commit/90cec27a91e617a7f9dff42b1c1b5c34c865f5d7) | 合成 MIDI の接続先変更、重複音、ペダルを検査。指定行のグループ予約を子孫まで一括で取り消し、演奏中の別行は維持。 | 送信エラーを伴わない同一 ID の 250 ms 未満の抜き差しを見逃す場合がある。実機往復は未測定。 |
| [P13](https://github.com/geekjapan/NDMS/issues/14) | [542af1c](https://github.com/geekjapan/NDMS/commit/542af1cccbf0b1f045fe02f6c7d3dc05bb41142c)・[2c87288](https://github.com/geekjapan/NDMS/commit/2c872887763c0bf0f62e0d00111dfabae0e6b90d) | 移調した MIDI ラックの発音後に並べ替え、4 音を正しい音程で解放。遅延中の経路変更、ペダル、キュー飽和時の再送を検査。 | 全楽器での飽和時の連続性と実機。 |
| [P14](https://github.com/geekjapan/NDMS/issues/15) | [5dab754](https://github.com/geekjapan/NDMS/commit/5dab7548841731170b7c529d39c2a2a1e2b0895b) | 模擬入力 4 系統を 10 分間録音し、計 115,200,000 フレームの PCM が一致。 | 通常のスケジューリングでは期限超過あり。実機ループバックは未測定。 |
| [P15](https://github.com/geekjapan/NDMS/issues/16) | [d6bb96d](https://github.com/geekjapan/NDMS/commit/d6bb96db48f399a49e1841d8a1cb73d8f0ba2612) | 6 種のワープとエンベロープをポインター入力で編集。60 秒の音声を読み込み波形とテンポを表示用に準備。 | 長尺素材と実機でのストリーミング負荷。 |
| [P16](https://github.com/geekjapan/NDMS/issues/17) | [d6bb96d](https://github.com/geekjapan/NDMS/commit/d6bb96db48f399a49e1841d8a1cb73d8f0ba2612) | 真のピークを −1 dBTP に正規化。外部デコーダーで WAV と FLAC の 16、24 ビットが一致。 | MP3 は誤差で評価。全形式の長時間比較。 |
| [P17](https://github.com/geekjapan/NDMS/issues/18) | [2c87288](https://github.com/geekjapan/NDMS/commit/2c872887763c0bf0f62e0d00111dfabae0e6b90d)・[b08944e](https://github.com/geekjapan/NDMS/commit/b08944e098029cb32e9c835dd9f1a93e0927eae2) | ドラム 400 パッドと Mosaic 192 音を量子化して照合。15 音源、計 1,350 万ブロックの定周期再生と Twin のスクリプト編集を検査。 | 固定版より遅い音源の調査、全プリセット、実機、Mosaic の外部素材を再起動後に使う手順。 |
| [P18](https://github.com/geekjapan/NDMS/issues/19) | [e349a3b](https://github.com/geekjapan/NDMS/commit/e349a3b222c42f437cfd02d30bb4653817e61806) | [Fine Clear の再計測](https://github.com/geekjapan/NDMS/issues/19#issuecomment-8108011144)。シンセと外部キー入力を通した 128 フレーム処理で p99 の中央値は 0.805 ms。バイパスとの差は 0.802 ms。 | 単体で開始位置をずらすと 7 回中 2 回が 1.5 ms 超。全モードの長時間比較。 |
| [P19](https://github.com/geekjapan/NDMS/issues/20) | [7984f54](https://github.com/geekjapan/NDMS/commit/7984f543241bc779d80e9ed8e318f42308d3f12c)・[1c32b17](https://github.com/geekjapan/NDMS/commit/1c32b17e478c9f1c045ad14ed4db708c83dee936) | v24 と v25 のラックを v39 で別名保存して元版で再読込。合成 VST3 ラックで発音位置と状態復元を検査。 | 旧版は合成した 2 プロジェクトの範囲。実製品の互換性。 |
| [P20](https://github.com/geekjapan/NDMS/issues/21) | [48a12e9](https://github.com/geekjapan/NDMS/commit/48a12e9c058980c9d70cf1e58f5d27ee4ce62294) | 自作 VST2・VST3 の編集窓を開き、ゲイン変更、リサイズ、状態復元を確認。VST3 で再生と書き出しを切り替えると、同じレートでも遅延が 64 と 80 フレームに切り替わる。 | 市販品と実機での表示。Wine でウィンドウマネージャーを外すと起動タイムアウトを観測。 |
| [P21](https://github.com/geekjapan/NDMS/issues/22) | [48a12e9](https://github.com/geekjapan/NDMS/commit/48a12e9c058980c9d70cf1e58f5d27ee4ce62294) | Pattern の行名・音階・試聴を保持し、行の移動、録音との同時保存、トラック並べ替え後の再読込を確認。ピアノロールの 1 万ノート描画も計測。 | テイクや未対応のタイミング情報を失う操作は拒否。実画面での混在選択、固定版との描画時間比較。 |
| [P22](https://github.com/geekjapan/NDMS/issues/23) | [da78342](https://github.com/geekjapan/NDMS/commit/da783424bbfe12be72386b191de771b530f078da) | 分離表示した機器のフォーカス、再配置、閉じる操作を画面を開かず検査。 | 実ウィンドウの切替、実機 Cue 出力と配線変更。 |
| [P23](https://github.com/geekjapan/NDMS/issues/24) | [0117e9b](https://github.com/geekjapan/NDMS/commit/0117e9b6668bddb5bd58571b721ee2d82997b8b3)・[1f81f21](https://github.com/geekjapan/NDMS/commit/1f81f211ad67be683493c1c8671fa37ebf55986f) | 同梱資料 141 件を追加。Linux の仮想画面で通信を切り、検索して本文を表示。 | 実出力の試聴遅延、外部配布元、全言語での表示。 |
| [P24](https://github.com/geekjapan/NDMS/issues/25) | [48a12e9](https://github.com/geekjapan/NDMS/commit/48a12e9c058980c9d70cf1e58f5d27ee4ce62294) | 静的ツール 339 件を照合。ローカル接続で 71 シナリオを実行し、38 件の編集を固定版と比較。 | 47 ツールは拒否応答のみ。固定版と Undo の結果が異なる編集が 5 件。 |
| [P25](https://github.com/geekjapan/NDMS/issues/26) | [48a12e9](https://github.com/geekjapan/NDMS/commit/48a12e9c058980c9d70cf1e58f5d27ee4ce62294)・[88c169b](https://github.com/geekjapan/NDMS/commit/88c169bfc43c14e2a6af3b2e7b526f118783a27b) | 履歴、選択範囲、共有サンプルへのアクセス条件を検査。静的登録 341 件中 235 件の名前と操作区分が一致。 | 残り 106 件、スクリプト同士の呼出し、Windows の隔離実行。 |
| [P26](https://github.com/geekjapan/NDMS/issues/27) | [60bc0d9](https://github.com/geekjapan/NDMS/commit/60bc0d90d9130f2351d658e3eb6672993c8eec64) | 固定版と NDMS のブラウザーを実際に接続。2 台の切断、権限取消、Undo、発音と消音を検査。 | 実スマートフォン、Safari、無線・USB とスピーカーを通した遅延。 |
| [P27](https://github.com/geekjapan/NDMS/issues/28) | [4b405bf](https://github.com/geekjapan/NDMS/commit/4b405bffa2a327d06c688af1371cdc91a8ea41f0) | [ローカル検索](../analysis.md)で 1,910 節を索引化。実モデルによる 2 項目の編集を一度で取り消せた。 | 初回索引作成には約 56 秒。実画面での全操作と実曲での品質評価。 |
| [P28](https://github.com/geekjapan/NDMS/issues/29) | [f84b227](https://github.com/geekjapan/NDMS/commit/f84b22738a631e441521f60627e86ebae6e5406e) | [Linux](linux.md) arm64 と [Windows](windows.md) x64 用のバイナリで VST2・VST3 の編集、保存、再承認、出力と子プロセス終了を確認。 | Windows 版は Wine 上で実行。Windows 実機、MSVC、各 OS の物理入出力と抜き差しは未確認。 |
| [P29](https://github.com/geekjapan/NDMS/issues/30) | [a8bc9ab](https://github.com/geekjapan/NDMS/commit/a8bc9abe26d16d46befc30ce18a472d9b8946a50) | Mac arm64 で C と .NET から元版の全 1,264 関数を実行。構造体 53 件が一致し、元の C# 試験 4,618 項目が両版で合格。 | 拡張 9 件があり公開名は完全一致しない。Mac の比較 4 条件は基準内。他の対象での実行と命令数の照合が残る。 |
| [P30](https://github.com/geekjapan/NDMS/issues/31) | [1136b3d](https://github.com/geekjapan/NDMS/commit/1136b3dfed340c8fb800a421dd9f3ec6f880fbbc) | [Mac と Linux の 4 構成](#同じソースから作った-dmg-と-appimage)でソース、実行ファイル、履歴復元と基準音を照合。Mac arm64 の試験用配布物で更新と切り戻しも確認。 | Windows セットアップ 2 構成、6 構成の実機、署名・公証、告知の内容、対応ソース、公開更新経路。 |

## 編集、保存、復元

### 旧形式の別名保存

過去の 21 版の保存処理で合成データを書き、[cf3e8d9](https://github.com/geekjapan/NDMS/commit/cf3e8d973926562da2cf5cf12ad58243b59f7f8f) の CLI で無編集と音量変更の 2 種類の複製を作った。v18〜35 と v37〜39 の全組で固定版の `ProjectService.Load` による再読込に成功した。v1〜17 と v36 の保存実装を対象にした試験は未実施。

- 無編集の複製と原本を同じ Rust 版で出力し、各 65,536 ステレオフレームが完全一致した。原本のハッシュに変化はなかった。
- 音量を 0.75 から 0.625 に変えた出力は、変更前に音量比を掛けた値との最大絶対差が 3.73 × 10⁻⁹。旧版のネイティブ音源の出力はこの比較に含めていない。
- 既存の保存先を置き換える場合、macOS と Linux では以前のバンドルが `.ndms-previous-*` として残る。保存を重ねるとディスク使用量が増える。Windows では新しい保存先を使う。
- 基準曲 `source.nota` の別名保存では、固定版による再読込と再シリアライズの後も `extraProbe=7` が残った。固定版の出力は P04 の基準 PCM とバイト単位で一致した。32 MiB の試験用ボリュームでは、容量不足になっても原本と既存の保存先は変わらず、書きかけの複製は残らなかった。
- [51cfe14](https://github.com/geekjapan/NDMS/commit/51cfe144e9961831e01517763ea95109783bdccb) では機器を並べ替えたとき、同じ ID を持つ候補に完全一致した機器が含まれていても一意性を確認する。未知の設定をどちらに残すか決まらなければ、保存先の公開前に拒否する。

### 操作の所要時間

[7aa9e1d](https://github.com/geekjapan/NDMS/commit/7aa9e1d008d0602f25494bde513a0e212adc7529) で[同じ合成入力を 100 組交互に測定](../../tools/history-check/README.md)した。単位は ms。初回は別集計。各区間の中央値を固定版と比べ、15% を超えて遅い区間を示す。

| 操作 | 固定版の中央値 | Rust の中央値 | Rust p95 | Rust 最大 | 性能判定 |
|---|---:|---:|---:|---:|---|
| 1,000 ノートの移動を準備 | 0.015350 | 0.022458 | 0.029333 | 0.059583 | 15% 超 |
| 1 拍移動して確定 | 0.022550 | 0.019230 | 0.032583 | 0.040583 | 範囲内 |
| 入力準備から確定まで | 0.037600 | 0.041938 | 0.061001 | 0.088583 | 範囲内 |
| 確定と Undo 後の全ノート取得 | 0.030700 | 0.023833 | 0.037583 | 0.046083 | 範囲内 |
| 入力準備・確定・移動後の取得・Undo 後の取得の合計 | 0.050650 | 0.047771 | 0.067249 | 0.094541 | 範囲内 |
| 新規素材 10 MiB の保存 | 35.794250 | 35.248208 | 54.423917 | 75.750958 | 範囲内 |
| 保存開始から固定版での再読込まで | 43.701313 | 42.923292 | 62.262666 | 84.934250 | 範囲内 |
| 100 版を一覧化 | 0.669600 | 0.441666 | 0.513000 | 0.549833 | 範囲内 |
| 第 38 版を編集可能な複製に復元 | 50.051000 | 43.351584 | 71.951668 | 109.034417 | 範囲内 |

P05 の絶対上限は確定 20 ms、Undo 後の取得まで 100 ms。型付きの音符を取得した場合、確定だけの中央値は固定版比で約 14.7% 短くなった。入力準備だけでは約 46.3% 長く、準備から確定までは約 11.5% 長い。P07 の復元は中央値で約 13.4% 短縮したが、p95 は 62.934400 から 71.951668 ms に伸びた。

[e845db4](https://github.com/geekjapan/NDMS/commit/e845db4ae7acf9585500eb4d09056ed0d9e19b92) では移動の取り消しに使う元の JSON 値を、生のマニフェストが必要になるまで取り出さない。60 組の確定は 0.019850 → 0.022812 ms。編集後に初めて JSON を読む場合、確定と Undo 後の取得は別の 40 組で 0.027000 → 0.081104 ms、編集前から JSON を読む 40 組は 0.044350 → 0.160750 ms だった。型付きの取得だけで全経路の性能を判定しない。

履歴復元では両版で分岐した履歴を開き、ステレオ 8,192 フレームが一致した。[51cfe14](https://github.com/geekjapan/NDMS/commit/51cfe144e9961831e01517763ea95109783bdccb) で、v33 の版にだけ含まれる音声と設定を復旧後に読み出した。通常の保存を途中で止めた場合は、マニフェスト、履歴とスクリプトの本文が同じ世代にそろうことも確認した。

### 旧版のラックと外部 MIDI

[7984f54](https://github.com/geekjapan/NDMS/commit/7984f543241bc779d80e9ed8e318f42308d3f12c) では、[旧形式の合成プロジェクト](../../crates/session/tests/legacy_rack_bundles.rs)の読み込みで、アルペジエーターの CC 宛先からスロット番号が省略されたときに先頭の機器を選ぶようにした。v24 と v25 の入力、各々を v39 に別名保存した出力の計 4 件を固定版の `ProjectStore.Load` で開いた。サンプル、ラック内の参照と各 512 フレームのステレオ PCM を照合した。外部プラグインは使用していない。

[30eed58](https://github.com/geekjapan/NDMS/commit/30eed58c0fde6fb76b07b57f47454a0ada03a544) の外部 MIDI 試験は、模擬した接続先で出力イベントと順序を比較した。再接続時は有効な音だけを復元する。配線変更時、遅れて発音する MIDI 効果に同じ入力が二重に渡らないことも確認した。C# の追加試験では機器の一覧を参照するケースがある。入出力はテスト用の音声と MIDI に限り、外部機器への送信やマイク録音は行っていない。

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
| P09 · 5dab754 | 11.625 | 5.000 | 4.541 | 9.875 | PASS、超過 0 |
| P11 · 5dab754 | 54.041 | 49.333 | 57.916 | 213.208 | PASS、超過 0 |
| P12 · 5dab754 | 21.791 | 15.833 | 16.291 | 21.958 | PASS、超過 0 |
| P13 · 5dab754 | 37.333 | 29.666 | 31.125 | 37.875 | PASS、超過 0 |
| P18 Utility · 5dab754 | 22.625 | 11.291 | 11.125 | 21.750 | PASS、超過 0 |
| P25 · 5dab754 | 22.083 | 14.666 | 14.541 | 22.000 | PASS、超過 0 |
| P17 Physical · 2c87288 | 26.541 | 86.125 | 79.041 | 80.958 | PASS、超過 0 |

P09、P11、P12 は各 90 万ブロックの PCM が一致した。両版で別途行った各 10 秒の計測で、監視対象の待機とファイル操作はともに 0 回。0709b5a で完走しなかった P13 は、5dab754 で発音位置と PCM が一致し、開始と終了の期限超過がともに 0 回だった。同じ 5dab754 で P18 の Utility を再測定した。計 90 万ブロックの両版間の PCM 最大絶対差は 0。解析式の出力にも一致し、バイパスとの差は最大 0.044194 だった。P25 の合成 DSP `scope_gain.ncdp` でも 90 万ブロックの PCM が完全一致した。以前の中断と再測定は別々に記録した。

### 29 種のエフェクト

[登録ごとの PCM、申告遅延と処理時間](effects.md)を記録した。fa033b6 の単体比較では、固定版との最大絶対差が 7.153 × 10⁻⁷ 以下だった。同じ公開版で各機器を両側 2 回ずつ、各 600 秒測定した。Strata は 2 回の周期遅れの後、3 回目に 4 区間を完走した。

### 8 音での連続再生

[2c87288](https://github.com/geekjapan/NDMS/commit/2c872887763c0bf0f62e0d00111dfabae0e6b90d) で [P17 の比較手順](../../tools/rt-check/README.md)を実施した。各音源で 8 個のノートオンを送り、8 音目を除くと出力が変わることを確認した。1 区間は 48 kHz、128 フレーム、225,000 ブロックで 10 分。表は実行順の処理時間 p99（µs）と、音源別の PCM 事前照合結果を示す。

| 音源 | 固定版 1 | Rust 1 | Rust 2 | 固定版 2 | 最大絶対差 | 初回周期の反復 |
|---|---:|---:|---:|---:|---:|---|
| Physical | 26.541 | 86.125 | 79.041 | 80.958 | 5.96e-8 | FAIL |
| Aurora | 184.000 | 336.875 | 340.125 | 198.041 | 4.47e-8 | FAIL |
| Volt | 34.583 | 132.000 | 135.333 | 62.875 | 4.47e-8 | PASS |
| Bass | 34.750 | 36.041 | 36.625 | 45.500 | 4.19e-8 | FAIL |
| Pendulum | 55.625 | 52.458 | 58.333 | 56.000 | 1.49e-8 | FAIL |
| Operator | 367.958 | 339.416 | 148.750 | 75.458 | 0.00e+0 | PASS |
| Grain | 181.708 | 187.416 | 188.625 | 189.666 | 2.24e-8 | FAIL |
| Flux | 161.291 | 183.166 | 72.916 | 146.125 | 3.73e-8 | FAIL |
| Rhythm | 38.833 | 83.458 | 37.708 | 52.541 | 2.24e-8 | FAIL |

| Monolith | 63.000 | 62.291 | 62.208 | 62.291 | 0.00e+0 | FAIL |
| Pentad | 148.083 | 170.958 | 177.666 | 141.500 | 9.91e-7 | PASS |
| Consort | 49.875 | 89.333 | 88.541 | 50.041 | 8.68e-7 | PASS |
| Keys | 30.875 | 24.166 | 23.791 | 75.041 | 0.00e+0 | PASS |
| Mosaic | 84.125 | 59.166 | 52.083 | 84.958 | 7.45e-9 | PASS |
| Twin | 790.625 | 567.875 | 218.958 | 166.916 | 2.89e-7 | PASS |

15 音源、計 1,350 万ブロックを同じ順序で照合した。期限超過、ブロック欠落、許容差 10⁻⁶ を超えるずれは観測しなかった。Rust の処理 p99 は最大 567.875 µs、単一ブロックは最大 1.235416 ms。楽器の選択とプリセット適用は最長 21.969 ms だった。メモリ確保の個別試験は全音源で通過した。外部トレースは未実施。

表の「初回周期の反復」は、巻き戻した後も最初と同じ PCM になるかを調べる別試験。8 音源で固定版自身も初回と異なった。両エンジンの 2 周目同士はすべて許容範囲だった。Aurora、Volt、Consort などでは Rust の両区間が固定版の両区間より 15% 超遅く、相対性能は未達。

### 4 系統の模擬録音

5dab754 では、物理入力に相当する 2 系統と内部入力 2 系統を模擬した。各系統はステレオ、48 kHz、128 フレーム。10 分間、225,000 回のコールバックを実行し、WAV 4 本の全フレームを照合した。

| スケジューリング | 処理 p99 | 処理最大 | 2.13 ms 超過 | 周期の期限超過 | 停止からテイク選択まで |
|---|---:|---:|---:|---:|---:|
| 通常 | 11.584 µs | 2.343 ms | 1 | 717 | 73.747 ms |
| Mach 時間制約 | 7.792 µs | 0.045 ms | 0 | 0 | 65.211 ms |

両方でコールバック中のヒープ操作と入力の欠落は 0 件。実機の音声入力や録音位置の校正は試していない。

### 過去の追加試験

同時ビルド中の e3a6b25 では、分離ホストのバッファ不足 2 回とソフトウェア出力の最大処理時間 2.651 ms が原因で追加試験 973 件中 2 件が失敗した。同一ソースで実行を分けた再試験は 973 件合格。実機の音切れは未測定。

## 実画面での確認

動画はアプリの表示だけを記録した無音の MP4。PCM の比較や機器の接続確認とは別に判定する。P21、P22 の表中の性能値は画面の表示装置を使わずに測った。

| 操作 | 画像 | 録画 | 観測した結果 |
|---|---|---|---|
| P08 · 8559845 | [Gain](p08-gain.png) | [終了を取り消す](p08-quit-cancel.mp4) | 未保存の変更を捨てずに編集を続けられた。 |
| P08 · 12e48c0 | [変更後のトラック](p08-ime.png) | [日本語の変換と確定](p08-ime.mp4) | Mozc で「日本語」に変換した。最初の Enter で文字が確定し、次の Enter でトラック名、ミキサー、インスペクターに反映された。 |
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

### 編集画面と通知

- [5352d7b](https://github.com/geekjapan/NDMS/commit/5352d7b396c9a421802b267e0d9f711c1a4a4870) の統合前の Linux arm64 版を Xvfb で開き、合成曲のトラックを 1 本から 2 本に増やした。30 秒の自動保存後にプロセスを強制終了し、再起動した画面の `Recover as…` で複製を作成。未保存の 2 トラックに戻った。別名保存して正常終了すると再起動後に候補は出ず、原本と音声のハッシュ、未知キー `extraProbe=7` を保持した。
- [1f81f21](https://github.com/geekjapan/NDMS/commit/1f81f211ad67be683493c1c8671fa37ebf55986f) の結合機能は、Linux arm64 の仮想画面で単一音声を選び Ctrl+J、Undo、Redo の順で操作し、別名保存した WAV が元のバイト列と一致した。Windows のパス修正前のビルドで実施。MIDI と音声の混在選択は部品試験で確認した。
- [cf3e8d9](https://github.com/geekjapan/NDMS/commit/cf3e8d973926562da2cf5cf12ad58243b59f7f8f) のピアノロールに 1 万音を表示し、40 回ずつ 3 組を測定した。描画の p95 は 3.149、3.484、3.699 ms、編集確定は 5.243、4.787、5.042 ms。egui の処理時間で、モニターへの物理表示は含まない。
- [60bc0d9](https://github.com/geekjapan/NDMS/commit/60bc0d90d9130f2351d658e3eb6672993c8eec64) の[ブラウザー比較](../../tools/reference/remote/README.md)では Chromium を 2 つの一時プロファイルで起動し、同じ Rust サーバーに接続した。各 40 回のタッチ送信からホスト受信報告までの p95 は固定版 9.38 ms、NDMS 8.69 ms。48 kHz、128 フレームのソフトウェア出力でピークが 0.001 を超えるまでの報告は 9.83 ms と 10.26 ms。解放後 3 ブロック連続の消音、切断、再接続、制御権取り消し時に履歴を増やさず値が戻ることも確認した。

## 解析と外部クライアント

- [マニュアル検索](https://github.com/geekjapan/NDMS/issues/28#issuecomment-8103289459)はモデルなしで初回 62.55 ms、100 回の p95 は 0.477 ms。multilingual-e5-small を使う場合は、索引作成を含む初回が 56.29 秒、次の質問が 30.17 ms。索引作成中も単語検索を使える。モデル解放後の索引再利用は、待機時間を 10 分から 1 秒に短縮して確認した。
- 835089a で 10 秒の校正信号を各 20 回前処理した。p95 は Basic Pitch が 44.28 ms、HTDemucs が 82.82 ms。推論と保存は計測に含めていない。
- [採譜とステム分離](../../tools/reference/analysis/README.md) では、48 kHz、10 秒の校正信号から両版が同じ MIDI 69 を 1 件検出した。4 ステムは各 480,000 フレーム。元版の PCM24 と保存後の Rust 版をデコードし、最大差は 2.3842 × 10⁻⁷ だった。モデル出力がフルスケールを超える場合があるため、保存前と保存後を分けて調べた。
- [C ABI の検査](../../tools/abi/README.md) では、固定版の C ヘッダーと変更していない `Nota.Engine.dll` から同じライブラリを呼ぶ。C と .NET で実際に呼んだ関数には重複がある。両者の件数は合算しない。
- [配布物](../../packaging/README.md) はローカルの動作確認用。macOS arm64 で [8e5b224](https://github.com/geekjapan/NDMS/commit/8e5b224dd0ba1263d6a17ba61cfff81eaffc1631) の 0.1.0 と [c0c06c3](https://github.com/geekjapan/NDMS/commit/c0c06c3d7225fdf2fc5d135fbde5ca1224d48820) の版番号だけを 0.1.1 にした試験ビルドを用意した。各 560 ファイルを照合し、更新と切り戻しの前後で CLI とデスクトップの版を確認した。設定、試験曲、ノートと版履歴はバイト単位で一致した。0.1.1 は未公開。署名、公証と外部配布は実施していない。

## 元版クライアントの検証

[a2028ab](https://github.com/geekjapan/NDMS/commit/a2028ab7c5e456634eb1bec76f7331352d0f8e5e) のライブラリを[固定版の C ヘッダーと照合](https://github.com/geekjapan/NDMS/blob/a2028ab7c5e456634eb1bec76f7331352d0f8e5e/tools/abi/README.md#L134)した。各対象で全 1,264 関数を公開し、53 構造体のサイズと整列、306 フィールドの位置が一致した。同じ条件を C11 の静的アサーションでも確認した。

| 対象 | ライブラリの SHA-256 先頭 12 桁 | 必須関数 | NDMS 拡張 | 合計 |
|---|---|---:|---:|---:|
| arm64-apple-darwin | `cb96da7e0c4f` | 1,264 | 9 | 1,273 |
| x86_64-apple-darwin | `7b9658ccc318` | 1,264 | 9 | 1,273 |
| x86_64-w64-windows-gnu | `f2fe9fb70148` | 1,264 | 15 | 1,279 |
| aarch64-w64-windows-gnu | `39f3af8e655c` | 1,264 | 15 | 1,279 |
| aarch64-unknown-linux-gnu | `4fa2b59e4ce1` | 1,264 | 15 | 1,279 |
| x86_64-unknown-linux-gnu | `edc9e8b5cfde` | 1,264 | 15 | 1,279 |

各環境で同じ 8,192 フレームの PCM を 64、128、512 フレーム単位で描画し、バイト単位の一致を確認した。Intel Mac 向けは Rosetta、Linux 向けはコンテナ、Windows 向けは Wine を使った。実機での全関数の呼び出しはこの検査に含まれない。

[4b405bf](https://github.com/geekjapan/NDMS/commit/4b405bffa2a327d06c688af1371cdc91a8ea41f0) の macOS arm64 ライブラリで、元の `Nota.Engine.dll` が取り込む全 1,264 関数を C と .NET の双方から実行した。[関数ごとの試験](https://github.com/geekjapan/NDMS/blob/4b405bffa2a327d06c688af1371cdc91a8ea41f0/tools/abi/groups.py)には Apple 標準 AU と試験用の VST2・VST3 を使い、以前の集計で未実行だった編集窓 6 件を含めた。窓を透過し、マウス入力を受けない状態で開閉と状態を照合した。表示の品質や市販プラグインの操作は含まない。

ライブラリの SHA-256 は `b67c2c30cd536361091b80a82a9b1ed7f482315e862e7fc716d4590231c8cf3d`。NDMS の拡張 9 件を含む[照合](https://github.com/geekjapan/NDMS/issues/30#issuecomment-8146888446)は成功した。公開名の完全一致を求める照合はこの 9 件の追加があるため終了コード 1。

[ae6665a](https://github.com/geekjapan/NDMS/commit/ae6665ac421d3ee3e7bbf0c9d642b80447254d07) の[レートと再生位置の検査](https://github.com/geekjapan/NDMS/blob/ae6665ac421d3ee3e7bbf0c9d642b80447254d07/tools/abi/offline_transition/README.md#L28)では、固定版の Null ドライバーによる 51 ケースのうち両版が扱う 31 ケースで戻り値、書き込み、再生位置と再生状態が一致した。連続操作 15 段階も一致した。バックエンド停止を前提とする `render_offline_at` を稼働中に呼ぶと、固定版はレートを変更し、Rust は実機のレートを維持する。どちらも無音を返す。

[元版 C# テストの手順](../../tools/abi/upstream_managed/README.md)に従い、1 メソッド 1 プロセスで起動し、指定したライブラリの読込を確認した。次の表は同じ Rust ライブラリで比較した結果。

| 実行モード | 分野 | メソッド数 | 固定版の合格数 | Rust の合格数 |
|---|---|---:|---:|---:|
| 既定 | 保存、履歴、テンポ、録音 | 43 | 1,073 | 1,073 |
| `--extra` | 配線、機器編集、ラック、クリップ編集 | 34 | 521 | 521 |
| `--full-project` | 元のテストプロジェクトから選んだ楽器、MIDI、Session、MCP などの追加試験 | 203 | 3,024 | 3,024 |

過去の c8eb6b9 では初回の追加試験で両側とも 2,476 項目に合格し、異なる 1 項目が時間制限を超えた。固定版の MIDI コントローラー試験で最長 16,216 µs（上限 5,333 µs）、Rust の Twin プリセット適用で最長 62.9 ms（上限 50 ms）だった。対象を含む 4 メソッド、184 項目を個別に再実行し、両側で全項目が通った。さらに当時の `--full-project` の全 143 メソッドを再実行し、両側で 2,477 項目に合格した。時間制限は変えていない。d6bb96d では Rust の `MainRoutingParallelTests` で 1 項目が 11.57 ms を記録して不合格となり、同じ `--extra` を再実行して両側の 521 項目が通った。高負荷時の再現性は引き続き調べる。

542af1c では Rust の `TwinTests.Run` で 52.6 ms を記録し、上限 50 ms を超過した。対象を 10 組再試験し、各組で両側の 119 項目が通った。Rust 版の最長時間は 20.2〜41.3 ms。[2c87288](https://github.com/geekjapan/NDMS/commit/2c872887763c0bf0f62e0d00111dfabae0e6b90d) では小さい状態を必要になった時点でファイルに書くよう変更した。同じパラメーター 1,001 件と 89 回の変更を含む 200 回の読込で、20 組の中央値は 20.129 ms から 2.892 ms に下がった。ファイルの作成に失敗した場合、取得時にエラーを返す。

### C API の処理時間の変遷

[素材追加時の準備を含む再計測](#素材追加時の準備を含む再計測)で初めて 4 条件がそろった。以下は変更前の測定記録。

[094426d](https://github.com/geekjapan/NDMS/commit/094426dd33d66b9f17f4b7746f46a91cae03d076) と元版を macOS arm64 の同じマシンで交互に実行した。[計測手順](../../tools/abi/perf/README.md)に従い、合成 WAV を読み込んだ 20 組の中央値を比較した。連続再生の試験とビルドが並行していたため、負荷の影響を含む。

| 処理 | 元版 | Rust 版 | 相対差 |
|---|---:|---:|---:|
| トラック情報の取得 1 万回、初回 | 66.44 µs | 70.69 µs | +6.4% |
| 同、2 回目 | 62.48 µs | 63.31 µs | +1.3% |
| 8,192 フレームの出力、初回 | 69.79 µs | 154.31 µs | +121.1% |
| 同、2 回目 | 45.90 µs | 50.02 µs | +9.0% |

出力 PCM は両版で基準と一致し、絶対上限の取得 100 ms、出力 500 ms を満たした。初回出力は相対差 15% の基準を超えた。固定版の `nota_perf.cpp` でも各 5 組を測り、`effect-base`、`effect-04`、`mix-1`、`silent-32` の 4 条件すべてが要再検査となった。特に無音の 32 トラックでは、音声 1 秒当たりの処理時間が元版 7.549 ms、Rust 版 44.198 ms だった。P29.09 は引き続き FAIL とする。

[9411e30](https://github.com/geekjapan/NDMS/commit/9411e3034fec2951468baa03a55be21c96724187) で同じ手順を繰り返した。長時間再生と Windows 向けの試験が並行していた。20 組の中央値は次のとおり。PCM は基準と一致し、絶対上限も満たした。初回出力は引き続き相対差 15% の基準を超えた。

| 処理 | 元版 | Rust 版 | 相対差 |
|---|---:|---:|---:|
| トラック情報の取得 1 万回、初回 | 68.13 µs | 65.42 µs | −4.0% |
| 同、2 回目 | 64.23 µs | 62.44 µs | −2.8% |
| 8,192 フレームの出力、初回 | 74.21 µs | 164.17 µs | +121.2% |
| 同、2 回目 | 46.52 µs | 47.92 µs | +3.0% |

元版の `nota_perf.cpp` で各 5 組を比較した。音声 1 秒当たりの処理時間の中央値を示す。

| 条件 | 元版 | Rust 版 | 元版の基準による判定 |
|---|---:|---:|---|
| `effect-base` | 1.478 ms | 1.857 ms | 要再検査 |
| `effect-04` | 6.281 ms | 6.865 ms | 基準内 |
| `mix-1` | 4.772 ms | 6.693 ms | 要再検査 |
| `silent-32` | 7.898 ms | 29.313 ms | 要再検査 |

[3511e6e](https://github.com/geekjapan/NDMS/commit/3511e6e587cd042daf3ba38a075ef7d9b966c02c) では、入力が静かなときのエフェクト処理を見直した。長時間のオーディオ比較と Wine の試験が並行していた。20 組の中央値を示す。

| 処理 | 元版 | Rust 版 | 相対差 |
|---|---:|---:|---:|
| トラック情報の取得 1 万回、初回 | 67.75 µs | 66.60 µs | −1.7% |
| 同、2 回目 | 63.60 µs | 63.44 µs | −0.3% |
| 8,192 フレームの出力、初回 | 78.94 µs | 169.35 µs | +114.5% |
| 同、2 回目 | 46.96 µs | 48.21 µs | +2.7% |

音声は両版とも基準データと一致した。初回出力が相対差 15% の上限を超えたため、この版では P29.09 は FAIL と判定した。元版の負荷試験は各 5 組を計測した。下表の値は音声 1 秒当たりの処理時間の中央値。

| 条件 | 元版 | Rust 版 | 元版の基準による判定 |
|---|---:|---:|---|
| `effect-base` | 1.442 ms | 1.880 ms | 要再検査 |
| `effect-04` | 6.309 ms | 6.988 ms | 基準内 |
| `mix-1` | 4.780 ms | 6.510 ms | 要再検査 |
| `silent-32` | 7.776 ms | 17.024 ms | 要再検査 |

### 素材追加時の準備を含む再計測

[a8bc9ab](https://github.com/geekjapan/NDMS/commit/a8bc9abe26d16d46befc30ce18a472d9b8946a50) の Mac arm64 版で、常駐する最初の素材を取り込むときに再生を準備した。[計測条件](../../tools/abi/perf/README.md)は変えず、合成 WAV を 48 kHz、128 フレーム単位で直列出力した。各組で起動順を入れ替え、OS のキャッシュは消去していない。下表は 20 組の中央値。

| 処理 | 元版 | Rust 版 | 相対差 |
|---|---:|---:|---:|
| トラック情報の取得 1 万回、初回 | 69.75 µs | 67.75 µs | −2.87% |
| 同、2 回目 | 65.25 µs | 64.60 µs | −0.99% |
| 8,192 フレームの出力、初回 | 87.48 µs | 83.50 µs | −4.55% |
| 同、2 回目 | 48.54 µs | 33.15 µs | −31.72% |

両版で PCM が基準と一致し、絶対上限と相対差 15% の基準を満たした。固定版の `nota_perf.cpp` でも 4 条件がすべて基準内に収まった。下表は各 5 組で音声 1 秒を処理したときの中央値。固定版の判定は最速値を使い、出力はピークと有限値を調べる。

| 条件 | 元版 | Rust 版 | 中央値の相対差 |
|---|---:|---:|---:|
| `effect-base` | 1.470 ms | 1.157 ms | −21.29% |
| `effect-04` | 6.357 ms | 6.378 ms | +0.33% |
| `mix-1` | 4.844 ms | 5.459 ms | +12.70% |
| `silent-32` | 8.158 ms | 8.196 ms | +0.47% |

別途、同じ入力で各版を 31 回ずつ計測した。下表は各試行で測った時間と合計の中央値。合計にエンジンの作成、トラック照会、ファイルへの出力は含めていない。前の Rust 版と比べると、初回出力の短縮分の一部は素材追加の時間に移った。

| 処理 | 元版 | [4b405bf](https://github.com/geekjapan/NDMS/commit/4b405bffa2a327d06c688af1371cdc91a8ea41f0) | [a8bc9ab](https://github.com/geekjapan/NDMS/commit/a8bc9abe26d16d46befc30ce18a472d9b8946a50) |
|---|---:|---:|---:|
| 音声素材の追加 | 0.118 ms | 0.183 ms | 0.248 ms |
| 素材の追加と初回出力の合計 | 0.198 ms | 0.346 ms | 0.322 ms |

[P29.09 の検証記録](https://github.com/geekjapan/NDMS/issues/30#issuecomment-8147735593)の Rust ライブラリは SHA-256 `084a1b72a74a1c7c0229363b8c56dbf185a3c07f34c543b7928f88400b2ffe65`。C と .NET で元版の 1,264 関数を呼び出し、構造体 53 件が一致した。拡張 9 件を除いた公開名の照合も通過した。命令数とアイドル時の負荷は未測定。他の楽器・エフェクトの相対性能と、各配布対象での検証は別に扱う。

## MCP の公開範囲

[48a12e9](https://github.com/geekjapan/NDMS/commit/48a12e9c058980c9d70cf1e58f5d27ee4ce62294) の[HTTP 検査](../../tools/reference/mcp/README.md)は合成曲とローカル接続で実施した。固定版の静的ツール 339 件について登録名、ツールセット、操作区分を照合。承認済みの構成と絞り込んだ構成の接続を SDK で確認した。ツール名の一致と、動作の一致は別に集計する。

- [fa033b6](https://github.com/geekjapan/NDMS/commit/fa033b61fe4bc630aae433ee31155258c4ade62c) のカタログを再照合した。承認済みの構成で静的ツール 339 件がすべて見つかり、ツールセット 15 種、操作区分、リソース、動的ツールの登録に関する検査は通過した。引数のスキーマまで含めた厳密な比較は終了コード 1。全 339 件で NDMS は未定義の最上位の引数を拒否する。19 件では配列の要素数や入れ子の項目などにも差がある。
- ローカルモデル機能付きの単体プローブは 71 シナリオを完走し、成功 1,288 呼出し、拒否 143 呼出し。少なくとも一度は成功したツールが 292 件、拒否応答だけを確認したものが 47 件だった。実行環境や所有者の許可を必要とする操作もある。
- 固定版と比較した編集 38 件のうち、33 件で編集前後と Undo・Redo 後の結果が一致した。ミュート、ソロ、テンポ、ループ、複数の機器パラメーターの変更では、固定版で Undo が成立せず、NDMS では 1 回で編集前に戻った。たとえばテンポを 120 から 136 に変えた後に Undo すると、固定版は 136 のまま、NDMS は 120 になる。差分検査の終了コードは 1。
- [5352d7b](https://github.com/geekjapan/NDMS/commit/5352d7b396c9a421802b267e0d9f711c1a4a4870) の Linux arm64 / Xvfb で、要求送信から画面の表示値が変わるまでを画素比較した。Utility のゲインを 0 から −6 dB にした 50 回の p95 は 87.345 ms、Undo は 86.136 ms。両状態を 48 kHz、4,800 フレームで浮動小数点 WAV に書き出し、ピーク差は −6.0000007 dB だった。ツール一覧の取得 40 回は p95 が 46.851 ms。

### 承認済みスクリプト

[JavaScript の登録](../../tools/reference/scripting/inventory.py)を照合した。固定版の静的登録 341 件のうち、読み取り 88 件、変更 166 件、破壊的操作 23 件、補助 2 件の計 279 件で名前と操作区分が一致した。グローバル関数 17 件も名前が一致した。残りの静的登録は 62 件。[利用者定義ツール](../../apps/script-host/tests/user_tools.rs)は実行ごとに許可されたものを JavaScript から呼び出せる。動的な登録は静的な件数に含めていない。`load_mosaic_preset` はローカルで実行する場合に限る。`get_session_selection` はローカルの選択範囲、`find_similar_samples` は明示的に共有したカタログが必要になる。静的な照合だけでは、引数や実行結果の一致は判定できない。

ドラムのチョークとチューニングは固定版と同じ範囲に補正する。Twin は新規トラックの作成、パターン編集、複数クリップへの変換と Undo を実ワーカーで検査した。読み込む既存の Twin は直下の内蔵音源 8 件まで。変換直後のクリップやオートメーションの再取得、保存済みモーションの長さが変わる一部の操作には再実行が必要になる。
