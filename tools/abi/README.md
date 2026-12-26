# 固定版 Nota と C ABI を照合する

`ndms-ffi` は Rust の `libnota_engine` を生成する。公開名と型は固定版 Nota の C ヘッダーに合わせる。基準の合成バンドルでは、元の `ProjectStore.Load` が Rust の C ABI を通じて読込と PCM 出力を行う。互換性の検査結果は関数、構造体、呼出元ごとに監査レポートで確認できる。

## 元のクライアントで試す

macOS arm64、Clang、Python 3.11 以降、.NET 10 SDK を使う。[P01 の固定版キャプチャー](../reference/README.md)でビルドした元の `Nota.Engine.dll` を用意する。`capture.json` の `library.path` が指すビルドディレクトリの親にある `probe/bin/Release/net10.0/Nota.Engine.dll` を使う。

```bash
cargo build --locked --release -p ndms-ffi
out=$(mktemp -d)
python3 tools/abi/smoke.py ../nota target/release/libnota_engine.dylib "$nota_managed_dll" "$out"
```

C クライアントは固定コミットのヘッダーをコンパイルする。C# クライアントは元の `Nota.Engine.dll` をそのまま使う。両者で日本語の WAV パスとトラック名、状態取得、リセット後の古いトラック、楽曲の再生、PCM、エンコーダーの寿命を検査する。PCM は 48 kHz、128 フレームのブロックで生成した 8,192 フレームを固定済みの元版出力とバイト単位で照合する。実際に読み込んだライブラリのパスを記録し、成功した呼出しを `tested.json` に保存する。

## 編集窓を開かずに追加検査する

上の検査と同じライブラリを指定します。`--no-editor-windows` は編集窓を必要としないキー入力、オートメーション、サンプラーの初期値などを検査します。窓を開く必要がある `hosted_rack_editor` は併用できません。

```bash
checks=$(mktemp -d)
python3 tools/abi/groups.py \
  --source ../nota --library target/release/libnota_engine.dylib \
  --managed "$nota_managed_dll" --base-evidence "$out/tested.json" \
  --group plugin_editor --group managed_device_editor \
  --no-editor-windows --output "$checks"
```

以下の監査で `--evidence "$checks/tested.json"` を指定すると、実際に呼び出した分だけを集計できます。無効なハンドルを渡す検査では、編集窓の表示や操作を確認できません。

## 未実装と未検証を数える

```bash
python3 tools/abi/contract.py \
  --source ../nota --library target/release/libnota_engine.dylib \
  --evidence "$out/tested.json" --output "$out/report.json"
```

監査は元版ヘッダー、C# のネイティブ宣言、動的ライブラリ、実行証拠を照合する。公開関数 1,264 件と構造体 53 件を出力する。終了値 1 は互換性の不足がある有効な監査結果を表す。終了値 2 は入力や検査自体の問題を表す。元版ヘッダーの別 OS・CPU 向け静的レイアウト検査は実クライアントでの試験と区別する。

## NDMS の認可拡張を検査する

既定の監査は固定版 Nota の公開 ABI と完全一致することを求める。NDMS の明示的な認可を使う macOS ビルドでは、次の 5 件を別の C プローブで検査する。

| 公開関数 | 動作 |
| --- | --- |
| `ndms_pluginhost_allow_stock_au` | 現在のプロジェクトで Apple AULowpass のホスト実行を認可する |
| `ndms_pluginhost_stage_rack_instrument` | 選択した VST3 を準備し、確認用のトークンとダイジェストを返す |
| `ndms_pluginhost_approve_rack_instrument` | 同じエンジンで確認済みの選択を認可する |
| `ndms_pluginhost_cancel_rack_instrument_selection` | 確認待ちの選択を取り消す |
| `ndms_pluginhost_revoke_rack_instrument` | 認可とホストインスタンスを破棄する |

[公開 C ヘッダー](../../crates/ffi/include/ndms/)を使う。指定するホストと VST3 は、このリポジトリからビルドした試験用のものを使う。VST3 を作るには、空のディレクトリを渡して `apps/plugin-host/tests/fixtures/build-macos.sh <directory> --instrument` を実行する。

```bash
extensions=$(mktemp -d)
python3 tools/abi/extension_contract.py \
  --source ../nota --library "$ndms_library" \
  --worker "$ndms_plugin_host" --fixture "$fixture_dir/NDMS Note.vst3" \
  --output "$extensions"

python3 tools/abi/contract.py \
  --source ../nota --library "$ndms_library" \
  --evidence "$out/tested.json" \
  --ndms-extension-evidence "$extensions/tested.json" \
  --output "$out/report-with-extensions.json"
```

拡張の証跡はライブラリの SHA-256、コンパイラのターゲット、固定版 Nota のコミット、C プローブの SHA-256 に結び付く。監査は各関数の公開宣言、コードとしてのエクスポート、認可と拒否の結果、選択構造体のサイズ・整列・フィールド位置を照合する。5 件すべてが通過した場合に限り、その 5 件を拡張として報告する。他の公開名は引き続きエラーになる。元版の件数や C／.NET の判定基準は同じで、完全一致の結果は `pinned_nota_exact_complete` に残る。
