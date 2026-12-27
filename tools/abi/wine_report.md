# Windows GNU のヘッドレス C ABI 実行結果を照合する

`wine_report.py` は、単一の `x86_64-pc-windows-gnu` Wine 実行をオフラインで検証する。Nota の固定コミット、Clang、`llvm-readobj`、Python 3.11 以降を使う。Wine の起動やビルドは実行環境で済ませておく。

## 実行結果を保存する

C クライアントは各プローブのソースと `tools/abi/wine_main.c` を MinGW GCC でまとめてリンクし、`-Wl,--wrap=main` を指定する。Wine で DLL を解放するときの標準出力の欠落を避けるため、ラッパーは出力のバッファリングを無効にする。元の `main` が 0 を返したときだけ標準エラーに終了記録を 1 行書く。検証時には、この記録とプロセスの終了値を両方確認する。

実行ごとに新しいログディレクトリと Wine prefix を用意する。`NDMS_ABI_NO_EDITOR_WINDOWS=1` を設定し、各プローブで `WINEDEBUG=+loaddll` を有効にする。`portable_groups.py prepare` で、変更していない元の `Nota.Engine.dll` に対して管理クライアントを準備する。C クライアントは同じチェックアウトと固定版の Nota ヘッダーから、アサーションを有効にしてビルドする。

実行当日に次のファイルをログディレクトリへ保存する。

| ファイル | 内容 |
|---|---|
| `groups` | 実行グループ名を 1 行に 1 件。対象は `core` と `portable_groups.matrix()` の全グループ。 |
| `status.tsv` | グループ名、クライアント名、終了値の 3 列。各列をタブで区切る。クライアント名は `c`、`dotnet`、`core` の場合のみ追加で `audition`。 |
| `results/<group>.<client>.out` と `.err` | プロセスの stdout と stderr。Wine の DLL ロード記録は stderr に残す。 |
| `core/{c,dotnet}.{pcm,flac,mp3}` | 2 クライアントの基準曲レンダーとエンコーダ出力。 |
| `core/nota_engine.dll` | 実行時に配置したエンジン DLL。 |
| `c-probes/*.exe` | `C:\ndms\bin` に配置した `smoke.exe`、`audition.exe`、各グループの EXE。 |
| `prepared.json` | `portable_groups.py prepare` が出力したマニフェスト。 |
| `managed.sha256` | `C:\ndms` を基点に、`bin/nota_engine.dll` と各管理グループに配置した `Nota.Engine.dll`、`Probe.dll`、`Probe.deps.json`、`Probe.runtimeconfig.json`、`nota_engine.dll` の SHA-256 を記録した `sha256sum` 形式。 |

各管理クライアントのグループディレクトリに `Probe.dll`、`Nota.Engine.dll`、`nota_engine.dll` を配置する。`C:\dotnet\dotnet.exe` で実行する。検証はこれらのロード先と、ネイティブプローブの `C:\ndms\bin` 配下のロード先を照合する。

実行が終了したら、実行環境でバッチのファイル一覧とハッシュを記録する。

```sh
sha256sum groups status.tsv results/* core/{c,dotnet}.{pcm,flac,mp3} \
    core/nota_engine.dll prepared.json c-probes/*.exe managed.sha256 > run.sha256
sha256sum run.sha256
```

実行環境が出力した `run.sha256` のハッシュと、配置前のビルド成果物の `nota_engine.dll` のハッシュを別途保管する。過去の実行結果を混ぜず、ログを回収した後に `run.sha256` を生成し直さない。この手順は検証者が実行環境と収集手順を信頼することを前提とする。

## 照合する

```sh
python3 tools/abi/wine_report.py \
    --run "$BATCH" --source "$PINNED_NOTA_CHECKOUT" \
    --run-sha256 "$RUN_MANIFEST_SHA256" --library-sha256 "$EXPECTED_LIBRARY_SHA256" \
    > tested-wine.json
```

成功時は終了値 0 と JSON を返す。実行の失敗、未実行、空または不正な呼び出し記録、ハッシュの不一致、期待する呼び出しやレイアウトの欠落は終了値 1 になる。終了値 0 のプローブでも、必要な stdout が空なら照合に失敗する。

`calls_in_group_receipts` は、正常終了したプローブが stdout に出した関数名をクライアント別に示す。C の呼び出し記録は該当 EXE の PE インポートとも照合する。`core_only_inferred_calls` は、基準曲と試聴の実行が成功し、既存の `smoke.py` と同じソース上の対応関係で集計に含めた関数名を示す。個別の呼び出しをトレースするプローブではないため、推定分の内訳を明示する。`editor_calls_not_run` の 6 関数には別途エディター実行が必要になる。

`runtime_c_layouts` は、C プローブが出力した構造体のサイズ、アラインメント、フィールドオフセットを保持する。`core_c_compile_assertions` は、C コアプローブのコンパイル時アサーションを Clang の固定ヘッダーのレイアウトと照合した結果を保持する。元の C# アセンブリと準備済み管理プローブは、実行時のロードパスと配置ファイルのハッシュを照合する。

この照合の対象は Wine 上のヘッドレス実行。ネイティブ Windows、実機オーディオ、性能ゲート、GUI エディターは別の試験で確認する。
