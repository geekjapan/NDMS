# Linux のリリース検証

[Linux 配布物の前提と組み立て](../../packaging/README.md)に沿って、Rust 1.95.0、Debian 12 (Bookworm) でリリース実行ファイルをビルドした。arm64 はネイティブ、x86_64 はエミュレーションで実行する。固定ソースは Git tree `1e1a7d3a9bdc4b0b9e666a3532ca528b07f5e4fc`。

## 依存関係

- ビルドには OS 側の C/C++ ツールチェーンと `pkg-config libasound2-dev libwayland-dev libxkbcommon-dev libegl-dev libgl-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev` を使う。公式の `rust:1.95.0-bookworm` コンテナで、依存をキャッシュした後は `cargo build --release --offline --locked -p ndms-cli -p ndms-desktop -p ndms-plugin-host -p ndms-script-host` を実行する。
- 実行には glibc、`libstdc++6`、`libgcc-s1` と ALSA の共有ライブラリが必要。ALSA のパッケージは Debian 12 で `libasound2`、Ubuntu 24.04 で `libasound2t64`。X11 でデスクトップを開くには `libx11-6 libxcb1 libxkbcommon-x11-0 libgl1 libegl1` も必要。XKB は起動時に動的に読み込まれるため、`ldd` や `--version` だけでは不足を検出できない。
- ソフトウェア描画での検証には `libgl1-mesa-dri libglx-mesa0 libegl-mesa0 xvfb xauth x11-utils xdotool` を追加する。AppImage を作成・展開する場合は `appimagetool`、対象アーキテクチャの type-2 runtime、`squashfs-tools`、`desktop-file-utils` と Python 3.11 以降を使う。

## PCM と X11

ビルド直後は `bin=target/release`、展開した AppImage では `bin=./squashfs-root/usr/bin` とする。リポジトリのルートから実行する。

```sh
test ! -e /dev/snd
bin=$(realpath "${BIN_DIR:-target/release}")
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/run"
"$bin/ndms" render tests/reference/source.nota "$scratch/render.f32le" \
  --frames 8192 --rate 48000 --block-size 128 --format f32le
cmp tests/reference/offline128.f32le "$scratch/render.f32le"
"$bin/ndms" save-as tests/reference/source.nota "$scratch/x11-smoke.nota"

xvfb-run -a -s '-nolisten tcp -screen 0 1440x920x24' env \
  -u WAYLAND_DISPLAY XDG_RUNTIME_DIR="$scratch/run" HOME="$scratch" \
  NDMS_DESKTOP_STATE_DIR="$scratch/state" PULSE_SERVER="unix:$scratch/no-pulse" \
  LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe \
  bash -euc '
    "$1/ndms-desktop" "$2/x11-smoke.nota" &
    app=$!
    trap "kill $app 2>/dev/null || true" EXIT
    window=$(timeout 20s xdotool search --sync --onlyvisible --name "x11-smoke.*NDMS" | head -n1)
    xdotool windowfocus "$window"
    xdotool mousemove --window "$window" 120 192 click 1
    sleep 1
    [[ $(xdotool getwindowname "$window") == "x11-smoke * · NDMS" ]]
    xdotool key --clearmodifiers ctrl+z
    sleep 1
    [[ $(xdotool getwindowname "$window") == "x11-smoke · NDMS" ]]
  ' _ "$bin" "$scratch"
```

PCM は 48 kHz、ステレオ 8,192 フレームの基準データとバイト単位で一致を確認する。GUI では合成プロジェクトを開き、トラックを追加してから取り消し、変更状態が元に戻ることを確認する。音声デバイスを割り当てないコンテナで実施し、ホストの入出力、Wayland、プラグイン画面、ファイルダイアログは検証に含めない。

## AppImage

組み立て時に指定した type-2 runtime のファイルを `runtime`、AppImage を `appimage`、対象の Rust ターゲットを `triple` に指定する。ランタイムのファイルサイズを使って FUSE なしで配布物を検証できる。抽出先の `usr/bin` を上の `BIN_DIR` に指定すると、同じ PCM と GUI の手順を再実行できる。

```sh
unsquashfs -o "$(stat -c %s "$runtime")" -d "$scratch/unpacked" "$appimage"
python3 tools/package/package.py verify "$triple" "$scratch/unpacked" --smoke
```

FUSE を使わない起動は `APPIMAGE_EXTRACT_AND_RUN=1 "$appimage" --version` で確認できる。実行ファイルが要求する最大の GLIBC、GLIBCXX、CXXABI シンボル版は展開した `usr/share/ndms/package.json` の `dependencies` に記録される。


## 実測結果

| 環境 | 確認できた操作 |
| --- | --- |
| Debian 12 arm64、ネイティブ、glibc 2.36 | CLI の基準 PCM、Xvfb でプロジェクトを開いてトラックを追加・取り消し、AppImage の直接起動と展開後の起動 |
| Debian 12 x86_64、エミュレーション、glibc 2.36 | CLI の基準 PCM、Xvfb で同じ GUI 操作、AppImage の展開後の起動 |
| Ubuntu 24.04 x86_64、エミュレーション、glibc 2.39 | 同じ x86_64 AppImage を展開し、CLI の基準 PCM と Xvfb で同じ GUI 操作 |

両アーキテクチャで CLI とデスクトップは最大 `GLIBC_2.35`、同梱する 3 本の補助実行ファイルは最大 `GLIBC_2.34` を要求した。検証環境の x86_64 エミュレーターは静的 PIE の type-2 ランタイムを `Exec format error` で拒否した。x86_64 の AppImage 直接起動は実機での確認が残る。
