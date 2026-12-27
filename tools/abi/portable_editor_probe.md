# Linux と Windows x64 の編集窓を C ABI から検査する

固定版 Nota `ea4778c2d0b1048340542d955fdaec28642636e7` の公開ヘッダーでコンパイルし、検査対象の Rust ライブラリにリンクする。ホスト、Gain と Note の VST3 は、同じ NDMS ソースからビルドした試験用のものを指定する。データディレクトリには空の一時ディレクトリを用意する。プローブはここに合成カタログ `plugins.xml` を新規作成する。

## Linux

C11 コンパイラ、Xlib 開発パッケージ、Xvfb が必要。ネットワーク、音声・MIDI 機器、既存の画面を渡さない隔離環境で実行する。下の `worker` と `library` には同じビルドの絶対パスを、`original` には固定版チェックアウトの絶対パスを設定する。

```sh
fixtures=$(mktemp -d)
sh apps/plugin-host/tests/fixtures/build-linux.sh --editor "$fixtures"
data=$(mktemp -d)
include="$original/src/native/nota.engine/modules/c_abi/include"
cc -std=c11 -Wall -Wextra -Werror -I "$include" -I crates/ffi/include \
  tools/abi/portable_editor_probe.c "$library" $(pkg-config --cflags --libs x11) \
  -Wl,-rpath,"$(dirname "$library")" -o "$fixtures/probe"
timeout 90s xvfb-run -a --server-args='-screen 0 1024x768x24 -noreset -nolisten tcp' \
  "$fixtures/probe" --isolated-display "$data" "$worker" \
  "$fixtures/NDMS ゲイン.vst3" "$fixtures/NDMS Note.vst3"
```

## Windows x64

MinGW-w64 x64 の C コンパイラを使う。Gain と Note は、`apps/plugin-host/tests/fixtures/vst3` の `ndms_fixture_vst3` をそれぞれ`--features editor` と `--features editor,instrument` で Windows x64 向けにビルドする。各 DLL を `NDMS Gain.vst3/Contents/x86_64-win/NDMS Gain.vst3` と `NDMS Note.vst3/Contents/x86_64-win/NDMS Note.vst3` に配置する。

```sh
x86_64-w64-mingw32-gcc-posix -std=c11 -Wall -Wextra -Werror \
  -I "$include" -I crates/ffi/include tools/abi/portable_editor_probe.c \
  "$library" -luser32 -o "$build/probe.exe"
```

`$library` には対象の `nota_engine.dll` または対応するインポートライブラリを指定する。新規 Wine プレフィックスと専用 Xvfb の準備は [Windows の隔離実行手順](../../docs/verification/windows.md#wine-の合成データ試験) に従う。プローブと同じディレクトリに対象 DLL と同じツールチェーンのランタイム DLL を配置する。下の例は隔離環境内の Xvfb セッションから実行する。入力にはドライブ文字で始まる絶対 ASCII パスを使う。

```sh
timeout 90s wine64 'C:\ndms-test\probe.exe' --isolated-display \
  'C:\ndms-test\data' 'C:\ndms-test\ndms-plugin-host.exe' \
  'C:\ndms-test\NDMS Gain.vst3' 'C:\ndms-test\NDMS Note.vst3'
```

終了コード 0 と6行の `call <関数名>` を確認する。診断窓はネイティブ API から表示、二重生成の防止、クローズ後の再表示を調べる。ラックでは対象ごとに表示通知を1件受け取り、実際に窓が表示されたことと、チェーンの削除後に窓が破棄されたことを OS の API で確かめる。`--headless` は専用画面なしでスリープ診断のみを実行し、残り5件を未実行と報告する。再実行には別の空ディレクトリを使用する。このプローブの記録は対象プラットフォームの C クライアントの実行結果を表す。

## 固定版の .NET クライアントで確認する

同じライブラリと試験用プラグインに対して、固定版の `Nota.Engine.dll` の公開メソッドからも呼び出す。SDK 10 と確認済みの固定版アセンブリの絶対パス `pinned` を使う。C の試験とは別の空のデータディレクトリを用意する。

```sh
out=$(mktemp -d)
cp tools/abi/portable_editor_probe.cs tools/abi/portable_editor_probe.csproj "$out/"
printf '%s\n' '<configuration><packageSources><clear/></packageSources></configuration>' > "$out/NuGet.Config"
dotnet restore "$out/portable_editor_probe.csproj" --configfile "$out/NuGet.Config" \
  -p:NotaManagedAssembly="$pinned" -p:NuGetAudit=false
dotnet build "$out/portable_editor_probe.csproj" --no-restore -c Release \
  -p:NotaManagedAssembly="$pinned" -warnaserror
probe="$out/bin/Release/net10.0/portable_editor_probe.dll"
data=$(mktemp -d)
timeout 95s xvfb-run -a --server-args='-screen 0 1024x768x24 -noreset -nolisten tcp' \
  dotnet "$probe" --isolated-display "$pinned" "$library" "$data" "$worker" \
  "$fixtures/NDMS ゲイン.vst3" "$fixtures/NDMS Note.vst3"
```

Linux の Xvfb には `-noreset` を指定する。窓の確認の合間に最後の X11 接続が切れても、次の確認時に同じ画面を使える。Windows x64 では .NET 10 の Windows x64 ランタイムにビルド済みの DLL、deps.json と runtimeconfig.json を渡す。新規 Wine 環境内で、ウィンドウマネージャーを起動した Xvfb を使う。パスはすべて Windows の絶対パスで指定する。

```sh
timeout 95s wine64 'C:\ndms-test\rt\dotnet.exe' 'C:\ndms-test\portable_editor_probe.dll' \
  --isolated-display 'C:\ndms-test\Nota.Engine.dll' 'C:\ndms-test\nota_engine.dll' \
  'C:\ndms-test\data' 'C:\ndms-test\ndms-plugin-host.exe' \
  'C:\ndms-test\NDMS Gain.vst3' 'C:\ndms-test\NDMS Note.vst3'
```

終了コード 0 と8行の `call` を確認する。C と共通の6関数に加え、通常トラックの編集窓を開閉し、閉じた後もプラグインがロード済みであることを確認する。ほかの OS や別のバイナリの未実行件数には合算しない。
