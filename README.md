# NDMS

[Nota の固定版](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7) を Rust に移植しています。対象はアプリ 0.64.1、エンジン 0.42.1、保存形式 v39 です。開発中のため、動作確認には合成データか、バックアップのある曲の複製を使ってください。

[ロードマップと受け入れ条件](docs/roadmap.md) ・ [移植範囲と残件](docs/verification/port/README.md) ・ [検証結果と操作動画](docs/verification/README.md) ・ [進捗 Issue](https://github.com/geekjapan/NDMS/issues/1) ・ [ローカル配布物](packaging/README.md)

ビルドには Rust 1.95.0 と対象環境の C/C++20 ツールチェーンを使います。音程を保つワープには [Signalsmith Stretch](crates/clip/vendor/README.md) を静的リンクします。元版のエンジンは不要です。

## デスクトップ版を試す

```sh
cargo run --locked --release -p ndms-run -- tests/reference/source.nota
```

macOS、Windows、Linux とも、リポジトリの中で同じコマンドを使います。デスクトップ版と、外部プラグインの走査と再生、スクリプトの実行に使うプログラムをまとめてビルドし、指定した曲を開きます。2 回目からは変更した部分だけをビルドします。

ビルドだけを行う場合は `cargo build --locked --release -p ndms-desktop -p ndms-plugin-host -p ndms-script-host` を使います。デスクトップ版は、自分と同じフォルダーにあるプログラムだけを起動します。`-p ndms-desktop` だけのビルドでは、外部プラグインとスクリプトを使えません。

引数を省くと新規作成や最近使った曲を選べます。トラック名やミキサーの Gain、Pan、Mute、Solo、テンポを変更し、Undo と Redo で編集を確認できます。「Play」で再生し、「Export audio…」でミックスやステムを書き出せます。

新しい曲の最初の「Save」（⌘S、Windows・Linux では Ctrl+S）は `.nota` の保存先を尋ねます。保存済みの曲と開いた曲は、その場所へ上書き保存し、版を記録します。曲を開いた後に他のアプリが内容を変えていた場合は、保存を中止します。macOS と Linux では、上書き保存したフォルダーは本人だけが読み書きできる権限になります。

別の場所に保存するには「Save as…」（⇧⌘S または Ctrl+Shift+S）を使います。既にある曲を選ぶと、置き換えるかを確認します。置き換えた曲は、新しい曲の隣の `.ndms-previous-*/project.nota` にすべて残ります。

**保存前のコピーが残ることがあります。** 上書き保存と版の切り替えでは、直前のバンドルを隣の `.ndms-previous-*/project.nota` へ移します。その全ファイルが新しいバンドルか版履歴に同じ内容で残っていると確かめたときだけ、このコピーを削除します。確かめられないときと、保存が途中で止まったときは残します。版の記録を切っている間は、最新のコピーを 1 つだけ残します。置き換えた曲のコピーと、以前の NDMS が残したコピーは自動では削除しません。「Version history…」の「Copies beside the project」に場所を表示するので、不要になったらご自身で削除してください。

**保存が途中で止まっても、曲は前か後の状態に戻ります。** Windows と、フォルダーを 1 回の操作で入れ替えられないディスク（exFAT など）では、曲のフォルダーを 2 回の改名で入れ替えます。その間は、隣に `.ndms-save-*.json` という記録を置きます。途中で止まったときは、次に曲を開くときか NDMS を起動したときにこの記録を読み、保存前か保存後のどちらかに戻して、もう一方の場所を示します。どちらのフォルダーも確かめられないときや、別のものがその場所に置かれていたときは、何も変えずに場所だけを示します。Windows では、ほかのプログラムが曲の中のファイルを開いていると保存できません。閉じてから、もう一度保存してください。

30 秒ごとの復旧用スナップショットは別に管理し、異常終了後に新しい場所へ復元できます。

macOS で確認した [ミキサーの表示](docs/verification/p08-gain.png) と [音量変更後の終了確認とキャンセルの動画](docs/verification/p08-quit-cancel.mp4) は合成信号の試験です。

設定、ログ、自動保存、復旧情報の場所は「Settings」の「Library」に表示します。`NDMS_DESKTOP_STATE_DIR` にフォルダーを指定して起動すると、まとめてそこへ移ります。Music と Documents に作る既定のフォルダーは移らないので、実験では `HOME` も分けてください。`NDMS_NO_AUDIO_DEVICE=1` を指定すると、音声機器を開かずに無音で動きます。`NDMS_NO_MIDI_DEVICE=1` を指定すると、設定で明示的に有効にするまで MIDI 入力を開きません。

Arrangement、Session、Modular は同じ曲を共有します。「Tools」から [音声解析](docs/analysis.md) を開くと、ローカルモデルで MIDI やステムを作れます。MCP と Remote の待受は初期状態ではオフです。このパソコン向けに開始した待受は、停止するまで、次に開く曲と次回の起動でも再開します。Remote をプライベートネットワークに公開した待受は再開しないため、毎回開始の操作が必要です。添付スクリプトは、内容を確認して承認するまで動きません。

## CLI で曲を開く

```sh
cargo build --release --locked -p ndms-cli
target/release/ndms inspect tests/reference/source.nota
target/release/ndms time tests/reference/source.nota --beat 1 --rate 48000
target/release/ndms render tests/reference/source.nota test.wav --frames 8192
target/release/ndms render tests/reference/source.nota test.flac --format flac24 --normalize
target/release/ndms render tests/reference/source.nota stems --stems --format pcm16 --dither
target/release/ndms devices
```

`inspect --manifest` で変換後の文書を確認できます。バンドル外の音源は `--sample-root` に指定したディレクトリ内だけを検索します。`time` はゼロ起点の拍、小節、フレームを変換します。

`render` の既定は 48 kHz ステレオの float32 WAV です。`--format` に `pcm16`、`pcm24`、`flac16`、`flac24`、`mp3`、ヘッダーなしの `f32le` を指定できます。MP3 の出力レートは 44.1 kHz と 48 kHz に対応します。16 bit の整数形式には `--dither` を指定できます。ステム出力の `--normalize` ではミックス全体から求めた同じゲインを使います。`--one-bar-tail` は終端を 1 小節延ばします。`--frames` 省略時はアレンジの末尾まで出力します。既存ファイルへの上書き、欠損した音源や未対応の処理を含むレンダーはエラーになります。

## 編集結果を新しいバンドルに保存する

```sh
target/release/ndms new First.nota --wav tests/reference/impulse.wav --volume 0.5 --version-note "取り込み"
target/release/ndms save-as First.nota Mix.nota --track 0 --name "信号" --volume 0.25 --pan -0.2 --version-note "音量調整"
target/release/ndms history Mix.nota
```

`new --audio` は WAV、FLAC、MP3 を検査し、取り込み元を変更せずに曲へ複製します。`--wav` は同じ操作の別名です。`new 曲名.nota --midi 入力.mid` は Standard MIDI File からテンポ、拍子、ノートとチャンネルを読み取ります。SMPTE 時間や小節の途中での拍子変更など、再現できない指定はエラーになります。

トラックは 0 から数えます。音量、パン、ミュート、ソロ、名前、テンポの変更をまとめて検証します。`--version-note` を指定すると複製に版を記録します。`ndms checkout Mix.nota <版ID> Restored.nota` でその版から編集を再開できます。`ndms recover <復旧用ディレクトリ>` で異常終了時のデータを確認し、末尾に保存先を追加すると別のバンドルに復元できます。

音源が欠けている場合は、ブラウザーの **Relink WAV…** で元の WAV を選び、別名で保存します。CLI では `ndms save-as Missing.nota Repaired.nota --relink-sample Take.wav` を使います。複数の音源は `--relink-sample` を繰り返して指定できます。音声データ、サンプルレート、チャンネル数から計算したハッシュが欠損した `samples/<32 桁の 16 進数>.wav` の参照と一致する場合だけ復元します。元の曲には書き込みません。

履歴は元版と同じく直下の文書と音源・プラグイン状態の参照を記録します。その他のサブディレクトリには現在の内容を引き継ぎます。過去版のスクリプトを照合できないときは復元を中止します。曲を開いても同梱スクリプトは実行しません。

## 基準データを検証する

Rust 1.95.0 を使い、macOS arm64 と Linux x86_64（glibc）で検証しています。Linux の `run` では binutils の `readelf` と glibc のローダー出力で、製品が宣言したライブラリと実行時に読み込んだライブラリを確認します。リポジトリのルートで次を実行してください。

```sh
cargo test --workspace --locked
cargo build --release --locked -p ndms-cli -p ndms-check
target/release/ndms-check verify tests/reference/reference.json
for size in 64 128 512; do
  target/release/ndms-check run tests/reference/reference.json target/release/ndms tests/reference/source.nota --block-size "$size"
done
```

`tests/reference/` の入力は左右の異なる位置に一つずつインパルスを置いた合成 WAV です。`verify` はファイルの SHA-256、フレーム数、ピークを検証します。`compare` は別の 48 kHz ステレオ f32le 出力を全サンプル比較します。音声の最大絶対差は 0.000001 までです。製品の依存関係と実行結果を調べるには `run` を使います。実行しなかった検査は `NOT RUN` です。

元版を使って出力を作り直す手順は [tools/reference](tools/reference/README.md) にあります。処理時間を比較する場合は [交互測定の手順](tools/perf/README.md) を参照してください。元版のビルドは比較専用で、バイナリは同梱していません。

### 追加の検証

- [編集・保存・復元の交互測定](tools/history-check/README.md) は固定版の .NET と Rust の結果を同じ合成素材で照合します。
- [ワープの比較記録](crates/clip/tests/warp-reference.md) に、ピーク位置、長さ、波形の残差、キャッシュの上限を記載しています。
- [一定周期での音声処理と待機の調査](tools/rt-check/README.md) は実機の入出力と分けて計測します。
- `ndms-plugin-scan` と `ndms-plugin-host` は macOS 標準の Apple AULowpass を別プロセスで調べます。現時点の検証範囲は明示的に選んだ機種の 64 フレーム処理、ブロック先頭の変更、状態の往復です。
- `ndms-script-host` は macOS で検証中の JavaScript 隔離プロセスです。元版のすべてのスクリプト API や制限値には対応していません。

## ライセンス

NDMS は 2026 年 12 月に開始した Rust 移植版です。[AGPL-3.0-only](LICENSE) を適用します。

原作 Nota — Copyright (c) 2026 Nota DAW Team and contributors. [原作者・貢献者](AUTHORS) ・ [原作のライセンス資料](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7/LICENSES)
