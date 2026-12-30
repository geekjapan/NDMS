# 音声解析とマニュアル検索のローカルモデル

NDMS は音声をこのパソコンの中で解析し、曲や音声を外部に送らない。通信するのは、「AI models」で確認してからモデルとランタイムをダウンロードするときだけになる。解析画面とコマンドの結果は新しい `.nota` に保存でき、アレンジのクリップから実行した結果は開いている曲に加わる。

| 処理 | 必要なモデル |
|---|---|
| クリップの「Convert」の Melody と Harmony、解析画面・CLI・MCP での採譜 | Basic Pitch |
| 4 トラックへの分離 | HTDemucs |
| ドラム変換とスライス、「Estimate MIDI (local DSP)」、音色による候補の並べ替え | 不要 |

## 開いている曲のクリップを MIDI に変換する

アレンジでオーディオクリップを右クリックする。「Convert」は固定版と同じ範囲と時刻で変換する。「Estimate MIDI (local DSP)」は、クリップが実際に鳴る時刻に合わせてモデルなしで変換する。

| メニュー | 項目 | 変換結果 |
|---|---|---|
| Convert | Melody to new MIDI track | Basic Pitch で採譜し、重なる音は振幅と長さの積が大きいほうを残して単音にする。 |
| Convert | Harmony to new MIDI track | Basic Pitch で採譜し、和音の各音を別のノートにする。 |
| Convert | Convert Drums | 打音の立ち上がりをキック、スネア、ハイハットに分類し、最も強い音をドラムラックのパッドに置く。 |
| Convert | Slice to New MIDI Track | 立ち上がりで切り分けた最大 64 個の音をパッドに割り当て、順に再生する。立ち上がりが足りない場合は 16 等分する。 |
| Estimate MIDI (local DSP) | Estimate melody (YIN) | 単音の音高を推定する。約 60 ms 未満の音は除く。 |
| Estimate MIDI (local DSP) | Estimate harmony (spectral) | 録音のチューニングに合わせて同時に最大 6 音を検出する。長く伸ばした和音に向く。最短の音はクリップの半拍を目安とする。 |
| Estimate MIDI (local DSP) | Drums at playback timing、Slice at playback timing | ドラム変換とスライスを再生時刻に合わせて行う。 |

2 つのメニューは、素材の読み方が異なる。

| | Convert | Estimate MIDI (local DSP) |
|---|---|---|
| 読み取る範囲 | トリムした範囲。先頭から最大 3,000 万フレーム（48 kHz で 625 秒） | 実際に再生される範囲。最長 30 秒 |
| 逆再生とワープ | 元の素材を順方向に読み、逆再生とワープ位置は反映しない | 反映する |
| ノートの時刻 | 読み取った範囲をクリップの表示上の長さに均等に割り当てる | ワープ位置、移調、テンポの変化に従う |
| ループするクリップ | 変換できる | 対象外 |

Basic Pitch がない場合、「Convert」には Melody と Harmony の代わりに「Set up Basic Pitch…」が表示される。固定版はモデルがないと自動で推定に切り替えるが、NDMS は精度の違う結果を取り違えないように別の項目に分けている。選択済みのモデルが後から失われた場合は、推定に切り替えずエラーになる。

Melody と Harmony の結果は Volt、ドラム変換とスライスの結果はドラムラックの新しいトラックになる。元の音声クリップはそのまま残り、1 回の取り消しで結果を削除できる。処理の中止、ノートの未検出、処理中のプロジェクト変更があった場合はトラックを追加しない。

## モデルを用意する

[固定版 Nota の配布情報](https://github.com/nota-daw/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/src/managed/Nota.Infrastructure/ModelStore/ModelCatalog.cs) と各配布元の利用条件を確認する。

### アプリからダウンロードする

1. 「Downloads」から「AI models…」を開く。音声解析画面の「AI models」からも開ける。
2. 採譜は Basic Pitch、ステム分離は HTDemucs、マニュアルの意味検索は multilingual-e5-small の「Download」を選ぶ。初回は OS と CPU に合う ONNX Runtime 1.23.2 とライセンス文書も含まれる。
3. 取得先と容量を確認し、「Download and install」を選ぶ。ファイルは GitHub または Hugging Face から取得する。この操作でプロジェクトや音声を送信することはない。
4. 「Installed · Verified」が表示されたら利用できる。確認中や取得中は「Cancel operation」で中止できる。ファイルが不足している場合や検査に失敗した場合、その組み合わせは導入されない。

削除するには対象の「Remove」を選び、「Confirm removal」で確定する。最後のモデルを削除すると共有ランタイムも削除される。LILT のデコーダーだけはダウンロードできず、手元のファイルを導入する。

### 手元のファイルを使う

必要なモデルと該当 OS・CPU の ONNX Runtime を同じフォルダーに置く。「AI models」の「Install」でそのフォルダーを選ぶ。初回にはランタイムと同じ配布元の `license.txt` と `third-party-notices.txt` も必要になる。NDMS は検査済みのコピーを管理し、元のファイルは変更しない。

| 用途 | ファイル名 | バイト数 |
|---|---|---:|
| 採譜 | `nmp.onnx` | 230,444 |
| ステム分離 | `htdemucs.onnx` | 174,264,717 |
| マニュアル検索 | `model_quantized.onnx` | 118,308,185 |
| 検索用の語彙 | `tokenizer.json` | 17,082,730 |
| macOS | `libonnxruntime.1.23.2.dylib` | CPU ごとに異なる |
| Windows | `onnxruntime.dll` | CPU ごとに異なる |
| Linux | `libonnxruntime.so.1.23.2` | CPU ごとに異なる |
| ランタイムのライセンス | `license.txt` | 1,094 |
| ランタイムの付属文書 | `third-party-notices.txt` | 333,022 |

サイズと SHA-256 は [検査に使う一覧](../crates/analysis/src/assets.rs) に固定した。実行するにはランタイムと選んだモデルの両方が検査に通る必要がある。別の版に同じファイル名を付けても使用できない。

## デスクトップで操作する

「Tools」から「Audio analysis…」を開く。採譜またはステム分離には導入済みのモデルを使う。別のフォルダーを直接使う場合は「Choose model folder…」で指定する。「Choose source audio…」で入力を選び、解析後に新規の保存先を指定する。音色検索では「Choose candidate samples…」で比較する音を最大 32 件選ぶ。距離が小さいほど元の音に近い。

「Audio analysis…」で選べるのは 8〜192 kHz の WAV、FLAC、MP3。ファイル選択を取り消した場合、解析結果は自動保存されない。

| 操作 | 入力の条件 |
|---|---|
| 採譜・音色検索 | 1 ファイル 30 秒以内かつ 64 MiB 以内 |
| ステム分離 | ファイル全体で 0.1 秒以上 10 分以内。64 MiB を超えるファイルも処理できる |

## 開いている曲のクリップを分離する

アレンジでオーディオクリップを右クリックし、「Separate Stems」を選ぶ。HTDemucs がまだないときは、AI モデルの画面でダウンロードの内容を確認する。「Download and install」を押すと、導入が済み次第そのクリップの分離を始める。「Cancel download」を押すか画面を閉じると、分離もやめる。この画面から導入できない構成では、「Choose model folder…」で HTDemucs とランタイムのある場所を選び、クリップのメニューでやり直す。

分離が終わると Drums、Bass、Other、Vocals の 4 トラックをグループにまとめ、元のクリップを無効にする。元の音声ファイルは保持する。1 回の取り消しで分離前の状態に戻せる。途中で中止した場合や、解析中に曲の内容が変わった場合は結果を反映しない。

分離できる範囲は 0.1 秒以上 10 分以内。ワープの設定によって、長さを判定する範囲が変わる。

- ワープが無効なら、クリップの前後に元音声から最大 1 秒ずつを加える。この余白を含めて 10 分以内なら、10 分を超えるファイルの一部も分離できる。分離後の各ステムは元音声と同じ長さのステレオ WAV になるため、元の長さが RIFF のサイズ上限に収まる必要がある。
- ワープが有効なら、元音声全体を分離してワープ位置を引き継ぐ。クリップの見かけの長さを変えても、判定に使う長さは変わらない。

## ローカルの MCP クライアントから使う

「Share audio analysis with local MCP clients」で共有する内容を確認する。サンプルを直接指定するには「Choose samples for MCP…」を選ぶ。WAV、AIFF、FLAC、MP3 を最大 128 ファイル、合計 1,600 万フレームまで選べる。選んだ内容を確認してから共有する。

`separate_stems` はアレンジのメニューからの分離と同じ範囲を使う。`convert_audio_to_midi` は「Convert」の Melody と Harmony と同じ範囲と時刻で採譜する。

## MIDI ノートのピッチ表現を作る

ピアノロールの Notes で対象を選び、「Pitch expression」から「LILT」を開く。「Generate LILT」は選択音のピッチ変化を作る。「Retake」はビブラート、立ち上がり、リリース、ドリフトのうち選んだ部分を作り直す。既存のテイクを一時的に無効にするには「Bypass LILT」、再び使うには「Restore LILT」を選ぶ。生成中に曲や選択が変わった場合は結果を破棄する。

モデルを導入していない場合、新規生成とモデルを使う再生成は無効になる。既存のテイクのドリフトだけはモデルなしで作り直せる。[固定版の配布条件](https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/LICENSES/third-party.md#locally-supplied-lilt-models)には重みの再配布許諾が記載されていない。NDMS に重みは含まれず、ダウンロードもできない。

利用できるモデルを自分で用意した場合は、全テンソルをファイル内に含む単体の ONNX グラフ `LILT_Vibrato_v1.onnx` と `LILT_Expression_v2.onnx` を使う。導入方法は 2 つある。

**アプリで照合値を入力する。** 「AI models」の LILT で「Provider verification for LILT」を開き、信頼できる配布元で確認した各ファイルのバイト数と SHA-256（16 進数 64 桁）を入力する。確認欄にチェックを入れてから「Install LILT…」で 2 点のあるフォルダーを選ぶ。最初に導入するモデルであれば、ONNX Runtime とその文書 2 点も同じフォルダーに置く。

**ビルドに照合値を含める。** 次の環境変数に値を設定してから `cargo build --locked -p ndms-desktop` を実行する。ビルド後に変数を設定しても有効にならない。両ファイルと ONNX Runtime を同じフォルダーに置き、「Audio analysis…」でそのフォルダーを指定する。

| ファイル | バイト数 | SHA-256 |
|---|---|---|
| `LILT_Vibrato_v1.onnx` | `NDMS_LILT_VIBRATO_BYTES` | `NDMS_LILT_VIBRATO_SHA256` |
| `LILT_Expression_v2.onnx` | `NDMS_LILT_EXPRESSION_BYTES` | `NDMS_LILT_EXPRESSION_SHA256` |

どちらの方法でも、モデルはフォルダーを確認するときと生成を始めるときに照合する。

## コマンドで操作する

`MODELS_DIR` にフォルダーを設定し、`input.wav` に解析したい音を用意する。最初のコマンドでビルドした後、`status` の `verified` を確認する。`status` はファイルを読み取って検査するだけで、ランタイムをロードしない。

```sh
cargo build --release --locked -p ndms-cli
target/release/ndms analyze --models "$MODELS_DIR" status
target/release/ndms analyze --models "$MODELS_DIR" transcribe input.wav Notes.nota
target/release/ndms analyze --models "$MODELS_DIR" separate input.wav Stems.nota
```

採譜結果には編集できる MIDI ノートが入る。ノートが見つからなければ保存しない。分離結果は入力のサンプルレートに戻し、ドラム、ベース、その他、ボーカルの順に並べる。固定版の PCM24 への書き出しと同じ範囲に収めて保存するため、モデルの出力がフルスケールを超えた部分はクリップする。

[固定版との比較手順](../tools/reference/analysis/README.md) は、短い校正用の音だけでタイミングと PCM の差を調べる。実曲での採譜や分離の品質評価は含まない。

## マニュアルを意味で検索する

Assistant の Ask ではモデルを用意しなくても単語で検索できる。意味の近い項目も探すには `Use installed search model` を選ぶ。手元のファイルを使う場合は、上表の検索用ファイル 2 点と ONNX Runtime を同じフォルダーに置き、`Load local search model…` で指定する。multilingual-e5-small が同梱マニュアルの 1,910 節を順に読み込み、単語と意味の両方で結果を並べる。質問や索引を外部に送る処理はない。

索引はメモリにだけ保持する。検索しないまま 10 分経つとモデルを解放し、次の検索時に同じフォルダーから読み直す。この場合は索引を再利用する。読み込みが終わるまで単語で検索できる。`Cancel` で読み込みを中断し、`Unload` でモデルを解放できる。Act への切り替えや録音開始でも検索モデルを解放する。これらの操作では索引も破棄する。
