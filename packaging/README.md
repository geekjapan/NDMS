<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# NDMS のローカル配布物

既存の実行ファイルを使う場合は、対象の Rust ターゲットで次の 4 パッケージを Release ビルドする。5 本の実行ファイルを同じディレクトリにそろえる。
ターゲット用の C/C++ ツールチェーンを用意する。Signalsmith の静的 DSP ライブラリは C++20 でコンパイルされる。

```sh
cargo build --release --locked --offline --target TARGET -p ndms-cli -p ndms-desktop -p ndms-plugin-host -p ndms-script-host
```

ローカル組み立てには Python 3.11 以上、Git、Cargo と下表のツールを使う。Cargo の依存ソースをローカルに用意しておく。組み立ては `--locked --offline` で依存関係を読み、出力先には新しいディレクトリを指定する。

| 配布物 | ターゲット | 組み立てツール |
| --- | --- | --- |
| macOS アプリと DMG | `aarch64-apple-darwin`、`x86_64-apple-darwin` | macOS の `hdiutil`、`codesign`、`lipo`、`otool` |
| Windows セットアップ | `x86_64-pc-windows-msvc`、`aarch64-pc-windows-msvc` | NSIS の `makensis`、LLVM の `llvm-objdump`、7-Zip の `7z` |
| Linux AppImage | `x86_64-unknown-linux-gnu`、`aarch64-unknown-linux-gnu` | GNU Binutils の `readelf`、`appimagetool`（`file` が必要）、SquashFS の `unsquashfs`、対象 CPU 用のローカル type-2 ランタイム |

## Linux x86_64 で同梱漏れを検出する

外部通信を遮断し、音声機器を割り当てていない試験環境を使う。Git にコミットしたソースと、`Cargo.lock` の全ターゲットの依存キャッシュを用意する。以下は署名や公開をせず、AppDir を作る手順。AppImage ランタイムは不要。HOME を切り替えるため、リポジトリのルートで試験用のシェルを開いて実行する。

```sh
set -eu
scratch=$(mktemp -d)
echo "$scratch"
triple=x86_64-unknown-linux-gnu
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$scratch/home" CARGO_NET_OFFLINE=true
mkdir -m 700 "$HOME"
python3 -B tools/package/package.py stage --from-source "$triple" "$scratch/linux"
stage="$scratch/linux/NDMS.AppDir"
manifest="$stage/usr/share/ndms/package.json"
digest=$(sha256sum "$manifest" | cut -d' ' -f1)
tag=$(python3 -c 'import tomllib; print("v" + tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
python3 -B tools/package/check_distribution.py "$triple" "$stage" "$digest" . \
  --check-local "$tag" --all-targets > "$scratch/distribution.json"
```

この例は自分で作った直後の目録から SHA-256 を記録する。受け取った配布物を調べるときは、別途信頼できる経路で得た値を使う。予定するタグ名が決まっていれば、その文字列を `--check-local` に渡す。Git タグの参照や作成は行わない。

- `--check-local` は `v` とワークスペースの版の完全一致を要求する。版は先頭に余分なゼロがない ASCII 数字の 3 要素とする。検査には依存を含む v2 の対応ソースが必要。実行ファイル 5 本、告知、フォント、スキル資料、未分類ファイルを検査し、デスクトップ内の変更履歴、同じ版の英語と日本語のリリースノート、更新照会先とリリースリンクの文字列を照合する。
- `--all-targets` は同梱した依存ソースから 6 構成の Cargo 依存と告知を再計算する。`source_targets` に対象別の予定ファイル名と告知不足が入る。実行形式と同梱ファイルを検査する対象は指定したステージのみ。
- 終了コード 0 は `local_check.status` が `PASS` の場合。1 は不足または不一致。詳細は `local_check.issues` か標準エラーを確認する。告知内容のレビュー、対応ソースの公開提供、実際の更新先は別途確認するため、全体の `status` は `UNRESOLVED` のまま。`--check-local` を省くと従来どおり未解決の記録を出力して 2 を返す。

次に、信頼したステージを同じ OS と CPU で起動する。Bash、Xvfb、xauth、xdotool、xprop、Mesa のソフトウェア描画と [Linux の実行用ライブラリ](../docs/verification/linux.md#依存関係) を用意する。

```sh
python3 -B tools/package/check_project.py "$triple" "$stage" "$digest" "$scratch/project" \
  --linux-x11 > "$scratch/project.json"
```

CLI の履歴復元と PCM の比較に続き、専用の HOME と Xvfb で `AppRun` を起動する。合成プロジェクトのトラック名を変更し、Undo、Redo、別名保存、終了後の CLI 再読込と原本の不変を確認する。プロジェクトは `$scratch/project/x11` に残る。最初の起動を前提に英語の画面と内蔵の保存ダイアログを操作する。`/dev/snd` がある場合は中止する。外部通信の遮断は実行環境側で行う。

AppDir と Nix のデスクトップファイル名は `io.github.geekjapan.ndms.desktop`。X11 の `StartupWMClass` は既存のウィンドウクラス `ndms.desktop` に合わせる。設定保存先とローカル更新の名前空間は変更しない。

## 同じ書庫から 6 対象をビルドしてノートを確認する

対象ごとに前掲のツール、Rust ターゲット、OS の開発ライブラリを用意し、同じコミットのクリーンなチェックアウトを使う。外部通信は環境側で遮断する。以下はローカルのステージを検査する手順で、タグの作成、署名、CI の実行、公開は行わない。

### Linux x86_64 の glibc 2.28 検査用に sysroot を用意する

Ubuntu 24.04 x86_64 で GCC 13、Binutils、Clang 18、pkg-config と Ubuntu の archive keyring を使う例。作業パスに空白、二重引用符、バックスラッシュを含めない。依存を取得できる環境で、一般ユーザーとして次のコマンドだけを実行する。

```sh
SYSROOT=$(env -i PATH=/usr/bin:/bin tools/package/bionic_sysroot.sh)
echo "$SYSROOT"
(cd "$SYSROOT/../deb" && sha256sum -c SHA256SUMS)
```

スクリプトは毎回 `target/bionic-amd64.*/` に専用の APT 設定を作る。`https://archive.ubuntu.com/ubuntu` の `bionic main` に限定し、APT が署名とパッケージのハッシュを検証する。版を固定した 9 個の deb を `dpkg-deb -x` で展開し、絶対リンクを sysroot 内の相対リンクに直す。インストールは行わない。後からダウンロードしたファイルを再照合できるように `deb/SHA256SUMS` を残す。

この sysroot は古い ABI に対するビルド・隔離試験専用。glibc 2.27、ALSA 1.1.3、GCC 7 の開発ファイル、GCC 8 系の共有ライブラリを使う。AppDir に sysroot や deb を入れない。取得後は外部通信を遮断する。次の書庫ビルドと同じシェルで、表示された絶対パスを `SYSROOT` に設定する。

```sh
export CXX_x86_64_unknown_linux_gnu=clang++
export CXXFLAGS_x86_64_unknown_linux_gnu="--gcc-toolchain=$SYSROOT/usr"
```

Signalsmith を C++20 でコンパイルする。ホストの libstdc++ ヘッダーは glibc 2.27 にない `pthread_cond_clockwait` を使う。Clang に sysroot の GCC 7 ヘッダーを指定し、C と Rust のリンクには引き続き GNU GCC を使う。

### 書庫を一度作る

全ターゲットの Cargo キャッシュを用意した環境で実行する。出力した SHA-256 とコミットを控える。

```sh
scratch=$(mktemp -d)
tag=v0.1.0
git rev-parse HEAD
python3 -B tools/package/package.py source "$scratch/input"
archive="$scratch/input/NDMS-source.tar.gz"
```

### 対象ごとに組み立てる

各環境で同じ書庫と候補のタグ名を指定する。`stage` と `build` の `--source-archive` は書庫の内容と実行属性を HEAD に照合し、全 `.crate` を `Cargo.lock` と照合する。ビルドに使う Cargo キャッシュは空でよい。次は Linux の例。`SYSROOT` には対象 CPU 用の信頼できる開発環境のルートを設定する。

```sh
triple=x86_64-unknown-linux-gnu
out="$scratch/$triple"
python3 -B tools/package/package.py stage --from-source --source-archive "$archive" \
  --sysroot "$SYSROOT" "$triple" "$out"
stage="$out/NDMS.AppDir"
digest=$(sha256sum "$stage/usr/share/ndms/package.json" | cut -d' ' -f1)
python3 -B tools/package/check_distribution.py "$triple" "$stage" "$digest" . \
  --check-local "$tag" > "$out/distribution.json"
receipt_sha256=$(sha256sum "$out/distribution.json" | cut -d' ' -f1)
echo "$receipt_sha256"
```

Linux AArch64 では `triple=aarch64-unknown-linux-gnu` とし、sysroot も切り替える。両 CPU とも GNU の `<arch>-linux-gnu-gcc`、`g++`、`ar` を同じ接頭辞で PATH に置く。sysroot にはヘッダー、起動用オブジェクト、glibc、ALSA などの開発ライブラリと pkg-config の定義が必要。シンボリックリンクがルート外に出ないものを使う。

`--sysroot` は対象の C/C++、Rust のリンカー、pkg-config に適用する。対象別の `CXX` に実行ファイル名を指定すると `g++` の代わりに使う。試験リンクで解決した `libc.so.6` が指定範囲外なら中止する。`package.json` の `source.binary_build_source.linux_sysroot` に GNU ターゲット、GCC と C++ コンパイラの版、その libc の SHA-256 を記録する。標準 C++ ライブラリなどはツールチェーン側からも選ばれるため、対象 OS と互換のものを使う。対象環境上で直接ビルドする場合は `--sysroot` を省略できる。

macOS と Windows は表のターゲットに切り替え、`--sysroot` を省く。ステージはそれぞれ `NDMS.app`、`NDMS`。目録は `Contents/Resources/package.json`、`licenses/package.json` にある。SHA-256 は macOS の `shasum -a 256` または PowerShell の `(Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()` でも取得できる。

### Windows 版をアプリから更新する

この手順は、セットアップで現在のユーザーの `%LOCALAPPDATA%\Programs\NDMS` に導入した版が対象です。配布ファイルの名前は `NDMS-<版>-<対象>-Setup.exe` です。版は先頭の `v` を除き、対象には `x86_64-pc-windows-msvc` または `aarch64-pc-windows-msvc` を使います。

1. 更新画面で候補の版と対象を確認します。配布ファイルとは別の、信頼できる経路で入手したインストーラーの SHA-256 を入力します。
2. **Download and update on quit** を選びます。NDMS は候補を一時フォルダーに展開し、ファイル一覧やハッシュを確認します。編集を保存して正常に終了すると切り替わります。すぐに再起動する場合は **Restart to update** を選びます。
3. 旧版は `%LOCALAPPDATA%\Programs\.ndms-update-*\previous` に残ります。切替後の検査や再起動プロセスの作成に失敗した場合は旧版を戻します。新しいプロセスが起動後に異常終了した場合や、移動中に電源が切れた場合は、インストール先と退避先の両方を確認してください。復元処理は既存のフォルダーを上書きしません。

### Linux の実行ファイルを判定する

```sh
python3 -B tools/package/package.py verify "$triple" "$stage" --glibc-2-28
```

GNU readelf で実行ファイル 5 本の CPU、ローダー、動的依存と要求シンボル版を読み直す。GLIBC の要求が 2.28 を超える場合、数値以外の要求がある場合、要求版を確認できない場合はファイル名を表示し、終了コード 1 を返す。実行ファイルは起動しない。`check_distribution.py` も `verified.glibc_symbols` に判定を記録する。`--check-local` の合否は同梱物の検査に限る。AppImage ランタイム、GLIBCXX、CXXABI、動的ロードと実機起動は別に確認する。

### Linux x86_64 のビルドに使ったライブラリで再生結果を確認する

信頼済みの AppDir と先ほどの bionic sysroot を使う。音声機器と外部通信を切り離し、試験用 HOME で実行する。

```sh
LD_BIND_NOW=1 python3 -B tools/package/check_project.py "$triple" "$stage" "$digest" \
  "$scratch/project-bionic" --linux-sysroot "$SYSROOT" > "$scratch/project-bionic.json"
```

sysroot のローダーの `--list` で 5 本の依存を照合する。解決先がルート外にある場合や libc の SHA-256 がビルド記録と異なる場合は中止する。同じローダーでデスクトップと CLI の版、CLI の別名保存、履歴復元、合成インパルスの PCM を検査する。`linux_sysroot_libraries` に各ライブラリの SHA-256 が残る。カーネルはホストのものを使う。X11 と実行時に追加で読み込むライブラリはこの検査に含めない。ホスト上の AppRun と編集操作は別の出力先で `--linux-x11` を使って確認する。

### 6 対象を集計する

`--distribution` に対象ごとの記録と作成時に控えた SHA-256 を指定する。次は 1 件の例。6 件なら同じオプションを 6 回指定する。

```sh
python3 -B tools/package/check_rollup.py --check-builds "$tag" \
  --distribution "$out/distribution.json" "$receipt_sha256" > "$scratch/release.json"
```

- `--distribution` を省くと HEAD の英日ノート本文、変更履歴とノートの SHA-256、予定ファイル名を確認できる。全対象が `NOT RUN` で終了コードは 2。
- `--check-builds` は 6 件の `--check-local` の成功、同一の書庫、現在のコミット、ロック、対象別のビルド引数、5 本の実行ファイルの記録、候補タグと埋め込み文書を照合する。Linux は両 CPU で GLIBC の判定も求める。`--all-targets` で依存を解決しただけの構成は未提出のまま。
- 終了コードは全対象の合格で 0、不一致で 1、未提出だけなら 2。実際の配布形式、実機、告知のレビューと公開可否は別に確認する。`publication_status` は `UNRESOLVED` のまま。

## 6 対象をまとめて組み立て、リリースの下書きを作る

`release.py` は、書庫の作成、各対象の `package.py build`、`check_distribution.py --check-local`、6 件の集計を続けて行う。どこにも送信せず、Git のタグも作らない。変更をコミットしたチェックアウトで実行する。

```sh
python3 -B tools/package/release.py v0.1.0 "$out" \
  --sysroot x86_64-unknown-linux-gnu "$SYSROOT" \
  --appimage-runtime x86_64-unknown-linux-gnu /path/to/runtime-x86_64
```

DMG は macOS、MSVC のビルドは Windows が要るので、**1 台で 6 件はそろわない。** 作れない対象は、足りないものを示して `NOT RUN` にする。残りは次の順で足す。

1. 最初の環境で上のコマンドを実行する。
2. `$out/source` を次の環境の新しい出力先へ写し、同じコミットで同じコマンドを実行する。全環境が同じ書庫からビルドする。
3. 各環境の `<対象>` フォルダーを 1 つの出力先に集め、もう一度実行する。完成した対象は作り直さず、記録と照合する。

終了コードは、6 件の合格で 0、失敗か不一致で 1、未実行が残れば 2。結果は `$out/report.json`、各ビルドの出力は `$out/<対象>.log` に残る。失敗した対象のフォルダーは調べるために残すので、直した後に自分で消す。

6 件が合格したときだけ、`$out/draft` に次を書く。

| ファイル | 内容 |
| --- | --- |
| `body.md` | `docs/release-notes/<版>.en.md` の本文。リポジトリ内のファイルへの相対リンクだけを、タグの GitHub の URL に直す |
| `release.json` | タグ、コミット、題名、下書きの指定、添付ファイルの名前、大きさ、SHA-256 |
| 配布物と `SHA256SUMS` | 配布物 6 件と、macOS の 2 件の署名記録。署名記録は `NDMS-<版>-<対象>.artifact.json` とし、アプリ内の更新も対象ごとの名前で探す |

写したフォルダーの記録は、その環境で控えた SHA-256 と比べてから使う。

### GitHub Actions で動かす前に決めること

[release.yml](../tools/package/release.yml) は、同じ道具を 4 種類の環境で動かす雛形。`tools/perf/ci.yml` と同じく、このリポジトリではまだ有効にしていない。GitHub で実行したこともない。使うときは `.github/workflows/release.yml` にコピーし、手で開始する。タグで始める設定と、下書きを Releases へ送る手順は入れていない。

次は公開と課金に関わるため、利用者が決める。

- macOS、Windows、Arm64 の実行環境を使うか。非公開のリポジトリでは、実行時間と保存容量に課金される場合がある。
- `vX.Y.Z` のタグで始めるか、手で始めるままにするか。
- 下書きを誰がどう送るか。自動にするなら、その 1 ジョブだけに `contents: write` を与える。公開は人が行う。
- Developer ID の署名と公証、Windows のコード署名を行うか。証明書の置き場所と費用も決める。
- 使う `appimagetool` と AppImage ランタイム。告知を確認したものの URL と SHA-256 を、リポジトリ変数 `APPIMAGE_TOOLS` に CPU ごとの `tool_url`、`tool_sha256`、`runtime_url`、`runtime_sha256` として入れる。
- Linux Arm64 の glibc 2.28 以前の sysroot。用意するスクリプトは x86_64 用だけなので、雛形のままでは Arm64 が glibc の検査で止まる見込み。

## ソースを同梱するビルド

配布物に対応するプロジェクトのソースを残す場合は、ビルド対象を Git にコミットし、実行ファイルのディレクトリを省いて `--from-source` を指定する。次は Mac の例。

```sh
scratch=$(mktemp -d)
python3 -B tools/package/package.py build --from-source aarch64-apple-darwin "$scratch/macos-arm64"
```

`stage` でも同じ指定を使える。ツールは HEAD から `NDMS-source.tar.gz` を作り、各ファイルの内容と実行属性をコミットの Git オブジェクトと照合する。照合済みのファイルだけを一時ディレクトリへ書き出し、そこで Cargo の Release ビルドを実行する。ビルド先は組み立てごとに作る一時ディレクトリ内の `target` で、`CARGO_TARGET_DIR` を共有しない。コンパイラは `RUSTC` か、未指定なら `PATH` 上の `rustc` を使用する。

アーカイブは `package.json` と同じ場所に入る。`source.binary_build_source` にコミット、コンパイラと Cargo の版、出力先を除く Cargo の引数、アーカイブと実行ファイル 5 本の SHA-256 を記録する。既存のバイナリを渡して組み立てた場合、この欄は `UNVERIFIED` になる。

方式 `cargo-release-from-archive-v2` では、`Cargo.lock` にある全ターゲットの crates.io の配布ファイルを、ローカルの Cargo キャッシュから `.ndms-crates/` に収録する。作成時と展開時に SHA-256 を照合する。不足や不一致があれば中止する。ビルドでは専用の空の `CARGO_HOME` と同梱ソースを使う。AWS-LC をシステムのライブラリに切り替える設定は解除しておく。

受け取ったソースから再ビルドする場合は、新しい一時ディレクトリにアーカイブを展開する。展開先やその祖先の `.cargo/config` か `.cargo/config.toml` による依存の差し替えを防ぐため、これらのファイルがあれば準備を中止する。作成側の `--from-source` にも同じ制限がある。Windows は短い展開先と長いパスに対応した環境を用意する。

展開先のルートで、空の専用ディレクトリを `CARGO_HOME` に指定して実行する。次は macOS と Linux の例。

```sh
export CARGO_HOME="$(mktemp -d)"
python3 -B tools/package/source_crates.py
```

この操作で `.ndms-offline/vendor/` と Cargo の設定ファイルができる。次に `source.binary_build_source.command` の配列を引数順に実行する。上の Mac の例では次のとおり。

```sh
cargo build --release --offline --locked --target aarch64-apple-darwin \
  -p ndms-cli -p ndms-desktop -p ndms-plugin-host -p ndms-script-host \
  --config .ndms-offline/config.toml
```

旧方式の `v1` で同梱したのは Git のソースのみ。SDK、コンパイラと OS の開発ライブラリは両方式とも別途必要になる。記録からビルド環境全体や再ビルドした実行ファイルの完全一致は保証できない。依存の配布条件、第三者が検証できる署名、公開した配布物と更新先は別途確認する。

## 組み立てと確認

```sh
scratch=$(mktemp -d)
python3 tools/package/package.py build aarch64-apple-darwin target/aarch64-apple-darwin/release "$scratch/macos-arm64"
python3 tools/package/package.py verify aarch64-apple-darwin "$scratch/macos-arm64/NDMS.app" --smoke
```

`stage` は検査済みのファイル配置を作る。`build` は配布物と `artifact.json` も作る。`--smoke` は同じ OS と CPU 上で CLI とデスクトップの `--version` を実行する。macOS のアプリにはバンドル ID とマイク使用目的を設定し、CLI と 3 本の子プロセスをデスクトップと同じ `Contents/MacOS` に置く。

macOS の `build` は検査済みのアプリを複製し、補助実行ファイル 4 本、アプリ本体の順にコピーだけをアドホック署名する。作成した DMG のチェックサムを検証して読み取り専用でマウントし、署名、全ファイルの SHA-256、権限、実行ファイルの依存関係を照合する。署名後のファイル一覧は `artifact.json` の `macos_ad_hoc_signing.signed_files` に記録する。Developer ID による署名と Apple の公証は含まない。

同梱の `package.json` は署名前の目録を保持する。上の `verify` とローカル更新には出力先に残った署名前の `NDMS.app` を使える。DMG から直接検査するには、読み取り専用でマウントしたアプリと、別途信頼できる経路で得た `artifact.json` の SHA-256 を指定する。署名による変更を許すのは 5 本の実行ファイルと追加された `CodeResources` だけで、これらも署名後の目録と一致する必要がある。

```sh
python3 -B tools/package/package.py verify aarch64-apple-darwin "$mounted_app" \
  --signed-artifact "$receipt" "$receipt_sha256" --smoke
```

以下の `check_project.py` と `check_distribution.py` も、署名済みアプリを指定するときは末尾に同じ `--signed-artifact "$receipt" "$receipt_sha256"` を加える。両ツールは `package.json` の SHA-256 も照合する。ローカル更新用の `update.py` は署名前の配置に限る。

Windows の例は PowerShell で実行する。セットアップを組み立て、7-Zip で一時フォルダーに展開して内容を確認する。導入、版の更新、削除の動作は[実機で確認する](#windows-のセットアップを実機で確認する)。[7-Zip の対応形式](https://www.7-zip.org/)

```powershell
$packageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("ndms-" + [guid]::NewGuid())
python tools/package/package.py build x86_64-pc-windows-msvc target/x86_64-pc-windows-msvc/release $packageDir
python tools/package/package.py verify x86_64-pc-windows-msvc (Join-Path $packageDir NDMS) --smoke
```

### Windows のセットアップが扱うファイル

セットアップは現在のユーザーの `%LOCALAPPDATA%\Programs\NDMS` に導入する。`package.py` はステージの全ファイル名を `windows_setup.py` で一覧にし、`ndms.nsi` がその一覧で導入と削除の両方を行う。フォルダーの中をまとめて消す命令は使わない。

- **更新**では、前の版の `Uninstall.exe` が自分の置いたファイルを消し、その後に新しい版を置く。NDMS が動いていれば、何も変えずに中止する。途中で止まったときは、同じセットアップをもう一度実行する。
- **削除**は Windows の設定にある「インストールされているアプリ」から行う。消すのは導入したファイル、セットアップが作ったショートカット、登録情報だけ。空でないフォルダーは残す。
- 曲、設定、自動保存、録音の復旧用の記録には、更新でも削除でも触れない。導入先に利用者が置いたファイルも残す。新しい版が同じ名前のファイルを置く場合は、利用者のファイルの末尾に `.ndms-kept` を付けて残す。
- `Uninstall.exe` がない導入先は、どのファイルが NDMS のものか分からないため、何も変えずに中止する。この変更より前のセットアップで導入した版が当たる。必要なファイルを移してから、フォルダーを手で消す。
- アプリ内の更新は、新しい版の `Uninstall.exe` も一緒に入れ替える。`.ndms-update-*\previous` に残る旧版は、セットアップでは消えない。

`tools/package/test_windows_setup.py` は `ndms.nsi` を読み、一時フォルダーの中で導入、更新、削除の流れをたどる。使っている NSIS の命令だけを真似た模型なので、`makensis` での組み立てと実機の確認を置き換えるものではない。Linux に wine64、`makensis`、X11 の画面があれば、`packaging/windows/test_setup.py` と `test_update.py` が実際のセットアップを動かす。

### Windows のセットアップを実機で確認する

x64 と Arm64 のそれぞれで、試験用の Windows ユーザーを使う。古い版と新しい版のセットアップを 1 つずつ用意する。

1. 古い版を導入する。スタートメニューから起動し、曲を保存する。設定を 1 つ変え、短い録音をする。
2. `%LOCALAPPDATA%\Programs\NDMS\licenses` に `my-note.txt` を置く。曲、設定、録音の各フォルダーと `my-note.txt` の SHA-256 を控える。場所は設定の「Where NDMS keeps its files」で分かる。
3. NDMS を起動したまま、新しい版のセットアップを実行する。動作中と表示して中止し、古い版がそのまま使えることを確かめる。
4. NDMS を終了し、新しい版を導入する。`ndms.exe --version` が新しい版を返すこと、古い版だけにあったファイルがないこと、手順 2 の値が変わらないことを確かめる。曲を開き、設定と録音が残っていることも見る。
5. アプリ内の更新でさらに新しい版へ切り替え、もう一度起動する。`Uninstall.exe` があることを確かめる。
6. NDMS を起動したまま「インストールされているアプリ」から削除する。中止することを確かめる。終了してから、もう一度削除する。
7. 導入先に `licenses\my-note.txt` だけが残り、ショートカットと「インストールされているアプリ」の行が消えたことを確かめる。手順 2 の値をもう一度比べる。
8. 新しい版を導入し直し、前の曲と設定で起動することを確かめる。

Linux は利用するディストリビューションのランタイムを前提とする。`package.json` で ELF のリンク先と要求される最大の GLIBC、GLIBCXX、CXXABI シンボル版を確認する。GUI の EGL/OpenGL、X11/Wayland、xdg-desktop-portal、音声の ALSA など、実機で必要になる構成は各環境で確認する。AppImage には対象 CPU の type-2 ランタイムを指定する。埋め込んだ SquashFS を展開して内容を確認し、ランタイムの SHA-256 を記録する。[AppDir 仕様](https://docs.appimage.org/reference/appdir.html)・[appimagetool の引数](https://github.com/AppImage/appimagetool#usage)

X11 で起動する環境には `libxkbcommon-x11.so.0` も必要となる。Debian と Ubuntu では `libxkbcommon-x11-0` パッケージが提供する。起動時の動的ロードを X11 上で確認する。

```sh
scratch=$(mktemp -d)
python3 tools/package/package.py build x86_64-unknown-linux-gnu target/x86_64-unknown-linux-gnu/release "$scratch/linux-x64" --appimage-runtime /path/to/runtime-x86_64
python3 tools/package/package.py verify x86_64-unknown-linux-gnu "$scratch/linux-x64/NDMS.AppDir" --smoke
```

## 同梱した CLI で基準曲を編集して復元する

対象と同じ OS と CPU で、展開したアプリ、信頼できる経路で取得した `package.json` の SHA-256、未作成の作業ディレクトリを指定する。作業先はアプリの外に置く。配布物を入手した経路とマニフェストの正しさは、実行前に確認する。

```sh
python3 -B tools/package/check_project.py aarch64-apple-darwin "$stage" "$manifest_sha256" "$scratch/project-test"
```

マニフェスト、収録ファイル、依存、CLI とデスクトップの版を照合してから、作業先に v39 の基準曲をコピーする。CLI でトラック名を変えて別名保存を 2 回行い、親の版を別の場所に復元する。原本のファイルのハッシュ、履歴の親子関係、各版を開き直した結果、基準音との最大絶対差を確認する。各回とも 48 kHz で 8,192 フレームを出力する。処理単位は原本で 128、最新版で 64、復元版で 512 フレーム。非有限値と 10⁻⁶ を超える差を拒否する。

成功時は JSON を出力し、曲と音声を作業先に残す。`first_cli_render_seconds` は最初の CLI 呼び出しから出力の確認までの時間。デスクトップの起動、実機での再生・録音は別に測る。

## 6 対象の検証記録を照合する

`python3 -B tools/package/check_rollup.py` で [操作 300 件](../docs/verification/operations.md) と [機能 293 件](../docs/verification/features.md) を数え直す。引数なしでは配布物の記録はすべて未提出になる。検証した対象ごとに、保存した記録と、その取得時に別途確認した SHA-256 を組にして指定する。

```sh
python3 -B tools/package/check_rollup.py \
  --artifact "$output/artifact.json" "$artifact_receipt_sha256" \
  --distribution "$qa/distribution.json" "$distribution_receipt_sha256" \
  --project "$qa/project.json" "$project_receipt_sha256" \
  --device "$qa/device.json" "$device_receipt_sha256"
```

- `--artifact` には `build` が出力した記録を指定し、同じディレクトリに DMG、セットアップまたは AppImage を置く。
- `--distribution` には `check_distribution.py`、`--project` には `check_project.py` の標準出力をそのまま保存して渡す。
- `--device` には実機で確認した環境、各操作の結果と根拠を記す。Linux では起動した Nix の出力ディレクトリを名前ごと記録の隣へコピーする。`nix_launch` に出力名と、対象・版・ソースコミット・実行ファイル 5 本の SHA-256 を記した JSON を指定する。必要な項目と形式は `--help` で確認できる。未実施は `NOT RUN`、理由を明記して省いた試験は `SKIP` として扱う。

Linux の `artifact.appimage_runtime` には、入力ランタイムのファイル名、SHA-256、告知レビュー状態が残る。AppImage があれば、SquashFS の手前にあるランタイムを照合して `embedded_sha256` と `payload_verified` を記録する。照合では、パッケージ生成時に書き込まれる `.digest_md5` 領域を考慮する。告知レビューは引き続き `REQUIRED` として扱う。

Nix の起動記録を照合するときは、`share/ndms/notices.json` の依存と告知の一覧、`LICENSE`、`AUTHORS`、各告知ファイルの SHA-256 を同じ対象の `distribution.notice_inventory` と照合する。目録のない古い記録では `nix_notice_metadata_missing` が残る。`--check-local` の失敗を含む記録には `local_payload_check_failed` が残る。

`distribution.notice_inventory` には、Cargo 依存の名前、版、取得元、レビュー状態、同梱した告知ファイルの SHA-256 と、その他の同梱告知の SHA-256 が入る。既存の配布記録にこの目録がない場合は `null` になる。必要な対象では、同じ配布ステージとソースを指定して `check_distribution.py` を再実行する。

引数は対象ごとに繰り返せる。終了コード 1 は不整合、2 は不足、0 は 6 対象の証拠が揃ったことを示す。配布の可否は、台帳に残る差異、告知や対応ソースの確認、実機の記録を含めて別に判断する。出力にはローカルパスや機器の情報が含まれるため、公開用には必要な結果だけを抜き出す。

## ローカル更新と切り戻しを試す

新しい試験ディレクトリと、同じターゲット向けに `package.py stage` で作った 2 版を用意する。各版の `package.json` の SHA-256 を、別途信頼できる経路で入手する。macOS では `NDMS.app/Contents/Resources/package.json`、Windows では `NDMS/licenses/package.json`、Linux では `NDMS.AppDir/usr/share/ndms/package.json` が対象となる。

```sh
scratch=$(mktemp -d)
python3 tools/package/update.py init "$scratch/update" aarch64-apple-darwin "$old_stage" "$old_manifest_sha256"
python3 tools/package/update.py stage "$scratch/update" "$new_stage" "$new_manifest_sha256"
python3 tools/package/update.py status "$scratch/update"
python3 tools/package/update.py apply "$scratch/update" --after-exit --check-versions
python3 tools/package/update.py rollback "$scratch/update"
```

`stage` はマニフェスト、全収録ファイル、実行形式、ネイティブ依存を照合し、現行版より新しい候補をコピーする。`status` は現行版と保留版を表示する。アプリの終了を確認してから `--after-exit` を指定する。更新版と同じ OS・CPU で `--check-versions` を指定すると、切り替えの確定前に信頼済みのデスクトップと CLI を `--version` で起動し、両方の版番号を照合する。どちらかが 10 秒以内に応答しなければ切り替えを中止する。終了時に適用するだけなら省略する。起動後に問題が見つかった場合は `rollback` で旧版に戻す。

更新ツールは、試験ディレクトリ内の `io.github.geekjapan.ndms` に版ごとのファイルを保持し、適用直前に候補を再検査する。検査または更新トランザクションが失敗した場合は旧版を維持する。試験対象は展開済みパッケージと版の切り替えで、GUI の再起動、署名、公証、ネットワーク配布、インストーラー適用は別途確認する。NDMS と Nota の設定、プロジェクトは更新ツールの作業領域外に置く。

```sh
python3 -B -m unittest discover -s tools/package -v
```

## Nix

Linux の x86_64 と aarch64 で、リポジトリのルートから Flakes を使える。Nixpkgs は `ff8c1669a92f2e940794464130164ea73ed8c9a6` に固定している。

```sh
nix build
nix run .#cli -- --version
nix run .
nix develop
nix flake check
```

`nix run .` でデスクトップを起動する。`nix flake check` は実行中のシステム向けにビルドし、デスクトップのバージョンと、CLI から v39 の曲を 2 回別名保存して親の版に戻す操作を確認する。原本の不変と 3 回のレンダリング結果を固定した PCM と照合する。音声機器は開かない。

従来の `nix-build` と `nix-shell` を使う場合は、同じ Nixpkgs のパスを指定する。`bin/` に実行ファイル 5 本、`share/ndms/` にライセンス、著者、`Cargo.lock`、依存一覧 `notices.json` と取得できた告知を配置する。デスクトップエントリーとアイコンも同梱する。開発シェルは同じネイティブライブラリを使う。[Nixpkgs の Rust パッケージ手順](https://nixos.org/manual/nixpkgs/stable/#rust)

```sh
nix-build packaging/nix/default.nix -I nixpkgs=/path/to/pinned/nixpkgs -o /path/to/local/ndms-result
nix-shell packaging/nix/shell.nix -I nixpkgs=/path/to/pinned/nixpkgs
```

画面の表示にはホスト側の OpenGL ドライバーも必要。NixOS では `/run/opengl-driver` を確認する。隔離した Xvfb での検証では、同じ Nixpkgs の Mesa をこの場所で参照し、ソフトウェア描画を使った。プラグインホストとスキャナーは環境変数を消去するため、X11 と XCB の検索パスを実行ファイルの RPATH に含めている。

`nix-build` の出力はローカルのインストール用で、パッケージの署名、更新、切り戻し、告知の内容確認は行わない。

## 配布判定に必要な証拠

`package.json` に対象、版、実行ファイルの依存、ソースのコミットと作業差分の有無、Cargo.lock と各ファイルの SHA-256 を記録する。対象の Cargo 通常依存とビルド依存、取得済み告知、組み込みフォント候補を記録し、Signalsmith Stretch と Linear の MIT 告知を同梱する。既存のバイナリを使う場合はビルド来歴と対応ソースの提供を確認する。告知ファイルがない依存や AppImage ランタイムの告知も出荷前に確認する。

ステージまたは展開済みの配布物は、記録済みの `package.json` の SHA-256 と、組み立て時のソースチェックアウトを指定して照合する。ステージのディレクトリ名には、対象に応じて `NDMS.app`、`NDMS`、`NDMS.AppDir` を使う。対象形式の検査ツールをローカルに用意する。ソース同梱方式の v2 では依存一覧と告知も検証済みのアーカイブから再計算する。それ以外ではローカルの Cargo 依存ソースが必要になる。

```sh
python3 -B tools/package/check_distribution.py aarch64-apple-darwin "$stage" "$manifest_sha256" "$source_checkout"
```

実行ファイルを起動せず、ネイティブ依存と収録ファイル、Cargo の依存一覧と告知、デスクトップに埋め込まれたフォント候補とスキル資料を照合する。ローカル更新の名前空間と対象を記録する。差異があれば終了コード 1 を返す。照合できた項目と未解決の項目を JSON に記録した場合は終了コード 2 を返す。`--from-source` の場合は、記録した各実行ファイルと同梱ソースを再照合する。告知の配布条件、対応するソースの提供と公開更新先の確認には別途証拠が必要になる。

Geist の Regular・Medium と Geist Mono の Regular・SemiBold は、[固定版のフォント](https://github.com/geekjapan/nota/tree/ea4778c2d0b1048340542d955fdaec28642636e7/assets/fonts) を変更せずにデスクトップへ埋め込む。各ファイルの SHA-256 を目録に記録し、著作権表示と SIL Open Font License 1.1 を `notices/geist/OFL.txt` に収録する。照合時はフォントのバイト列と告知の両方を検査する。

Cargo 配布物に告知ファイルがない場合は `cargo-notices/index.json` の収録元を照合する。同じクレート名と版で、Cargo 配布物の VCS コミットと取得済み告知の SHA-256 が一致した場合だけ、固定した上流ソースの告知を同梱する。この照合はオフラインで行う。

「Help」の「About NDMS」から開く「Third-party notices」は、[登録簿](third-party-notices.json) をデスクトップに埋め込んで表示する。登録簿は `inventory.py` が配布物の `notices.json` と同じ収集処理で作り、6 対象それぞれの依存、フォント、スキル資料、Signalsmith、Rust 標準ライブラリの告知を含む。画面には実行中の OS と CPU の分だけが出る。`Cargo.lock` の依存や告知を変えたら、次のコマンドで作り直す。

```sh
python3 tools/package/inventory.py --register
```

登録簿が `Cargo.lock` に追いついていない場合はデスクトップの試験が、対象ごとの収集結果と異なる場合は `package.py` が失敗する。Rust 標準ライブラリの告知は [NOTICE.txt](rust-library/NOTICE.txt) に置く。リリースのビルドに使う Rust の版を変えたら、ツールチェーンの `share/doc/rust/COPYRIGHT-library.html` と見比べて更新する。

クレートの宣言から許諾文を補う場合は `cargo-notices/declared/index.json` に対象を限定する。名前、版、ロックのチェックサム、宣言と許諾文のハッシュを照合する。`declared_license_source` には Cargo の著者名も記録する。`--all-targets` の `declared_license_only` は、上流の独立した告知がないものだけを数える。著者名から著作権者や年は推定しない。

| 依存と Cargo の著者名 | 照合した一次配布物と同梱物 |
| --- | --- |
| gpu-alloc 0.6.2、gpu-alloc-types 0.3.1、gpu-descriptor 0.3.2、gpu-descriptor-types 0.2.0。Zakarum | 各 `.cargo_vcs_info.json` のコミットから、両プロジェクトの開発者の著作権表示を含む `COPYING`、`license/MIT` と `license/APACHE` を収録。最後のファイルは短い告知なので Apache-2.0 の全文も残す。 |
| spirv 0.3.0+sdk-1.3.268.0。Lei Zhang | [rspirv の該当版](https://github.com/gfx-rs/rspirv/tree/e91a5debc10c395b36db7721dfff6326d697a1e2) の `LICENSE` を収録。`autogen_spirv.rs` は Khronos の SPIR-V 文法から生成された。上流書庫に文法のサブモジュール本体は含まれず、その告知は別途確認する。 |
| block 0.1.6、malloc_buf 0.0.6。Steven Sheldon | [block](https://github.com/SSheldon/rust-block/tree/47178790cfc9d4a8b092051d8b413b78bd31254a) と [malloc_buf](https://github.com/SSheldon/malloc_buf/tree/a7811e5f4c6f9685dd57ad9bfe34e9bf6b0ba4f9) の同版タグと Rust ソースを照合。`malloc_buf` の公開マニフェストには `.gitignore` の除外指定が加わる。独立した告知は見つからず、MIT 標準文と著者表記を収録。 |
| hexf-parse 0.2.1。Kang Seonghoon | [hexf の該当版](https://github.com/lifthrasiir/hexf/tree/4225763d744183d720f575ae96d04161b4d08ea0) の `parse/Cargo.toml` とソースを照合。独立した告知は見つからず、`/usr/share/common-licenses/CC0-1.0` の標準文を収録。 |

配布前に著作権表示、追加告知と配布条件を別途確認する。

ピッチ・音源分離を利用するときは、対象 OS と CPU 向けに固定された ONNX Runtime 1.23.2 と承認済みモデルを分析用フォルダーに用意する。これらは配布物に同梱していない。ONNX Runtime は分析時に動的ロードされるため、ELF、PE、Mach-O の依存一覧とは別に読み込みを確認する。

署名対象はアプリ、実行ファイル、生成した配布物。署名、公証、更新配布、更新失敗時の復旧、設定の分離、6 対象の実機確認はローカル組み立てとは別に記録する。実機での初回起動、録音、編集、書き出し、再読込の合否には、それぞれの操作証拠が必要となる。

現在は Apple 向けの `objc2-foundation` が使う `Queue::main().exec_sync` を、`dispatch2` に委譲する [NDMS の互換クレート](../crates/dispatch-main/NOTICE) で提供する。依存の一覧ではリポジトリ内のマニフェストと一致するときだけ、その告知を採用する。

以前の `2f157c7` の依存を対象に告知ファイルの有無を検査した。Linux arm64 / x64 では 350 / 351 件、Windows arm64 / x64 では 282 / 283 件で未発見 0 件。macOS arm64 / x64 では 308 / 309 件のうち各 1 件が未発見だった。`dispatch 0.2.0` はマニフェストの MIT 表記を確認できたが、対応するソースの版に独立した告知ファイルが見つからなかった。この件数はファイルの検出結果で、配布可否を判定するものではない。
