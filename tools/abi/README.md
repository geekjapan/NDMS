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

### macOS arm64 で編集窓を表示せずに検査する

`--transparent-editors` は AppKit の編集窓を透明にし、マウス入力を受け取らない状態で生成、状態確認、終了まで行います。画面の見た目やユーザー操作は検証対象外です。`--no-editor-windows` と同時に指定できません。ライブラリとホストには同じソースからビルドした信頼済みのものを使ってください。古いバイナリの混在を検出すると、窓を作る前に停止します。検査には自作の VST3 と macOS 標準の AU を使います。

```bash
fixture_dir=$(mktemp -d)
checks=$(mktemp -d)
sh apps/plugin-host/tests/fixtures/build-macos.sh "$fixture_dir" --editor
export NDMS_TEST_HOSTED_WORKER="$PWD/target/release/ndms-plugin-host"
export NDMS_TEST_MANAGED_STOCK_EDITOR="$NDMS_TEST_HOSTED_WORKER"
export NDMS_TEST_VST3_GUI_WORKER="$NDMS_TEST_HOSTED_WORKER"
export NDMS_TEST_VST3_GUI_FIXTURE="$fixture_dir/NDMS Editor.vst3"
python3 tools/abi/groups.py \
  --source ../nota --library target/release/libnota_engine.dylib \
  --managed "$nota_managed_dll" --base-evidence "$out/tested.json" \
  --group plugin_editor --group managed_device_editor --group hosted_rack_editor \
  --transparent-editors --output "$checks"
```

Linux と Windows で実際の窓を検査するときは、[C と .NET の編集窓プローブ](portable_editor_probe.md) を隔離環境で実行する。ヘッドレス検査での無効なスロットの拒否と、窓を開閉できた記録は別々に残す。

## 未実装と未検証を数える

```bash
python3 tools/abi/contract.py \
  --source ../nota --library target/release/libnota_engine.dylib \
  --evidence "$out/tested.json" --output "$out/report.json"
```

監査は元版ヘッダー、C# のネイティブ宣言、動的ライブラリ、実行証拠を照合する。公開関数 1,264 件と構造体 53 件を出力する。終了値 1 は互換性の不足がある有効な監査結果を表す。終了値 2 は入力や検査自体の問題を表す。元版ヘッダーの別 OS・CPU 向け静的レイアウト検査は実クライアントでの試験と区別する。

## NDMS の認可拡張を検査する

既定の監査は固定版 Nota の公開 ABI と完全一致することを求める。NDMS の明示的な認可を使う macOS ビルドでは、次の 9 件を別の C プローブで検査する。

| 公開関数 | 動作 |
| --- | --- |
| `ndms_pluginhost_stage_track_effect` | トラックの VST2 または VST3 エフェクトを複製して確認用の情報を返す |
| `ndms_pluginhost_approve_track_effect` | トークン、ダイジェスト、クラス ID を照合して認可する |
| `ndms_pluginhost_attach_track_effect` | 再承認したエフェクトを、保存済みの同じバイナリのスロットに接続する |
| `ndms_pluginhost_revoke_track_effect` | 認可を破棄し、保存可能な状態を残す |
| `ndms_pluginhost_allow_stock_au` | 現在のプロジェクトで Apple AULowpass のホスト実行を認可する |
| `ndms_pluginhost_stage_rack_instrument` | 選択した VST3 を準備し、確認用のトークンとダイジェストを返す |
| `ndms_pluginhost_approve_rack_instrument` | 同じエンジンで確認済みの選択を認可する |
| `ndms_pluginhost_cancel_rack_instrument_selection` | 確認待ちの選択を取り消す |
| `ndms_pluginhost_revoke_rack_instrument` | 認可とホストインスタンスを破棄する |

[公開 C ヘッダー](../../crates/ffi/include/ndms/)を使う。指定するホストと VST3 は、このリポジトリからビルドした試験用のものを使う。下の手順で音源とエフェクトの両方をビルドする。

```bash
fixture_dir=$(mktemp -d)
sh apps/plugin-host/tests/fixtures/build-macos.sh "$fixture_dir"
sh apps/plugin-host/tests/fixtures/build-macos.sh "$fixture_dir" --instrument
extensions=$(mktemp -d)
python3 tools/abi/extension_contract.py \
  --source ../nota --library "$ndms_library" \
  --worker "$ndms_plugin_host" --fixture "$fixture_dir/NDMS Note.vst3" \
  --effect-fixture "$fixture_dir/NDMS ゲイン.vst3" \
  --output "$extensions"

python3 tools/abi/contract.py \
  --source ../nota --library "$ndms_library" \
  --evidence "$out/tested.json" \
  --ndms-extension-evidence "$extensions/tested.json" \
  --output "$out/report-with-extensions.json"
```

拡張の証跡はライブラリの SHA-256、コンパイラのターゲット、固定版 Nota のコミット、C プローブの SHA-256 に結び付く。監査は各関数の公開宣言、コードとしてのエクスポート、認可と拒否の結果、選択構造体のサイズ・整列・フィールド位置を照合する。9 件すべてが通過した場合に限り、その 9 件を拡張として報告する。他の公開名は引き続きエラーになる。元版の件数や C／.NET の判定基準は同じで、完全一致の結果は `pinned_nota_exact_complete` に残る。

## VST2・VST3 が受け取る再生位置を検査する

一時ディレクトリに専用のプラグインをビルドする。このモードでは音声出力にテンポや拍位置を符号化する。既存のゲイン試験とは別のファイルを指定する。

```sh
set -eu
fixtures=$(mktemp -d)
case $(uname -s) in
  Darwin) sh apps/plugin-host/tests/fixtures/build-macos.sh "$fixtures" --transport ;;
  Linux)  sh apps/plugin-host/tests/fixtures/build-linux.sh --transport "$fixtures" ;;
  *) exit 2 ;;
esac >"$fixtures.paths"
export NDMS_TEST_VST2_TRANSPORT_FIXTURE="$(head -n 1 "$fixtures.paths")"
export NDMS_TEST_VST3_TRANSPORT_FIXTURE="$(tail -n 1 "$fixtures.paths")"
cargo +1.95.0 test --locked -p ndms-plugin-host \
  --test vst2_transport --test vst3_transport -- --ignored
```

macOS では独立したワーカーに 64、128、512 フレームずつ渡し、テンポ変更とループ折り返しを含む結果を短いブロックの基準出力と照合する。

```sh
cargo +1.95.0 build --locked -p ndms-plugin-host
NDMS_TEST_HOSTED_WORKER="${CARGO_TARGET_DIR:-$PWD/target}/debug/ndms-plugin-host" \
  cargo +1.95.0 test --locked -p ndms-engine --test hosted \
  hosted_tiles_keep_the_input_clock_across_callback_sizes_and_loop_wraps -- --ignored --exact
```

## Linux で固定版クライアントを実行する

Clang、`nm`、Python 3.11 以降、glibc の Linux aarch64 または x86-64 と .NET 10 ランタイムを使う。準備に使用する .NET 10 SDK は別の OS にあってもよい。固定版の `Nota.Engine.dll` を指定し、NuGet の取得元を空にした状態で実行ファイルを準備する。

```sh
prepared=$(mktemp -d)
python3 tools/abi/portable_groups.py prepare \
  --dotnet "$sdk/dotnet" --managed "$nota_managed_dll" --output "$prepared"
```

準備したディレクトリを Linux の隔離環境に移す。ネットワーク、既存の画面、ユーザーデータ、物理オーディオ・MIDI 機器は渡さない。同じ NDMS ソースからビルドした Linux 用の Rust ライブラリ、プラグインホスト、[Gain と Note の合成 VST3](portable_editor_probe.md#linux) を使う。`original` は固定版のコミットを Git で参照できるローカル Nota チェックアウトを指す。

```sh
out=$(mktemp -d)
python3 tools/abi/portable_groups.py run \
  --source "$original" --library "$linux_library" \
  --prepared "$prepared" --dotnet "$runtime/dotnet" --worker "$worker" \
  --effect-fixture "$fixtures/NDMS ゲイン.vst3" \
  --instrument-fixture "$fixtures/NDMS Note.vst3" --output "$out"
```

C と固定版 .NET を別プロセスで実行する。コア試験も実行し、固定 PCM とエンコーダー出力を照合する。各クライアントのログと実際にロードしたライブラリのパスを保存する。失敗したグループの後も次の試験を続ける。各クライアントが終了値 0 で完了し、ロード先と呼出し記録を検証できた場合にその分を `tested.json` の成功件数に含める。選択した試験で失敗がある場合や、全試験でヘッドレス対象の1,258関数に欠落がある場合は終了値 1。入力の準備や検証に失敗した場合は 2。調査時は `--group` を繰り返して範囲を選べる。`--group core` はコア試験を指定する。

Apple AULowpass と AppKit 専用の試験は Linux の対象外。ラックでは認可した VST3 Gain のパラメータ、状態と PCM を確認し、Note で音源を検査する。実際の窓の証拠は [編集窓プローブ](portable_editor_probe.md) で同じ SHA-256 のライブラリを別途検査して記録する。

## 6 対象の公開 ABI を静的に監査する

macOS arm64／x86_64 の Mach-O、Linux aarch64／x86_64 の ELF、Windows x64／arm64 の PE を調べる。各ターゲット向けの C 宣言 1,264 件と構造体 53 件の型・サイズ・整列・フィールド位置を、固定版 Nota ヘッダーの macOS arm64 向けコンパイル結果と照合する。元の C# のインポート名も固定版から読み取る。macOS 向けの NDMS 拡張は、Apple 純正 AU の許可 1 件、ラックインストゥルメントとトラックエフェクト各 4 件、選択構造体 1 件を照合する。Linux と Windows で公開する NDMS 拡張は、スキャン 3 件、ラックエフェクト 4 件、ラックインストゥルメント 4 件、トラックエフェクト 4 件と、選択構造体 3 件を照合する。トラックエフェクトの選択型はラック音源の構造体に別名を付けている。

```bash
python3 tools/abi/portable_contract.py --source ../nota \
  --library "$mac_library" --target arm64-apple-darwin > "$out/mac-static.json"
python3 tools/abi/portable_contract.py --source ../nota \
  --library "$linux_library" --target aarch64-unknown-linux-gnu > "$out/linux-static.json"
python3 tools/abi/portable_contract.py --source ../nota \
  --library "$windows_library" --target x86_64-w64-windows-gnu > "$out/windows-static.json"
```

macOS の検査には `nm -arch` が使える環境が必要。Intel 版は `x86_64-apple-darwin` を指定する。Linux x86-64 では `x86_64-unknown-linux-gnu`、Windows MSVC では `x86_64-pc-windows-msvc` または `aarch64-pc-windows-msvc` を指定する。Arm64 の Rust ターゲット `aarch64-pc-windows-gnullvm` に対応する Clang の指定は `aarch64-w64-windows-gnu`。Clang、`llvm-nm`、`llvm-readobj` は `--clang`、`--nm`、`--coff-reader` で変更できる。公開名、宣言、構造体の欠落・追加・不一致があれば終了値 1、対象ファイルやツールが不正なら 2。JSON にはライブラリの SHA-256 と対象トリプルを記録する。

このコマンドの `static_complete` は、ファイルの公開名と C ヘッダーの検査結果を示す。PE の公開テーブルからは関数の実体や転送先を検証できない。C の構造体レイアウトを調べるため、ライブラリ内部の Rust 表現との照合には別の証拠が必要になる。`runtime` は `not_run` になり、C や .NET の呼出し証跡が必要な既存監査とは独立して使える。

対象 Linux 上で次の C プローブを実行すると、選択構造体 3 件の `sizeof`・整列・`offsetof` をコンパイラで確認し、公開拡張 15 件の無効引数の拒否またはスキャン認可の解除を実行できる。空の作業ディレクトリで実行し、ログもそこに保存する。プラグインやオーディオ機器は使わない。

```bash
repo=$PWD
work=$(mktemp -d)
mkdir -p "$work/include/nota"
git -C ../nota show \
  ea4778c2d0b1048340542d955fdaec28642636e7:src/native/nota.engine/modules/c_abi/include/nota/nota_engine.h \
  > "$work/include/nota/nota_engine.h"
cc -std=c11 -Wall -Wextra -Werror \
  -I"$work/include" -I"$repo/crates/ffi/include" \
  "$repo/tools/abi/portable_probe.c" "$linux_library" \
  -Wl,-rpath,"$(dirname "$linux_library")" -o "$work/portable-probe"
(cd "$work" && LD_DEBUG=libs ./portable-probe > probe.out 2> loader.err)
```

`linux_library` には絶対パスを指定し、`loader.err` で実際のロード先を確認する。このプローブの実行範囲は列挙した呼出しに限られる。認可後のスキャンやホスト処理、元の .NET クライアント、Nota 1,264 件の動作は別の試験で確認する。
