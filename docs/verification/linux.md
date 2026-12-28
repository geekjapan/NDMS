# Linux のリリース検証

[Linux 配布物の前提と組み立て](../../packaging/README.md)に沿って、Rust 1.95.0、Debian 12 (Bookworm) でリリース実行ファイルをビルドした。arm64 はネイティブ、x86_64 はエミュレーションで実行する。初回検証のソースは Git tree `1e1a7d3a9bdc4b0b9e666a3532ca528b07f5e4fc`。

## arm64 の編集・再生試験

[094426d](https://github.com/geekjapan/NDMS/commit/094426dd33d66b9f17f4b7746f46a91cae03d076) の arm64 版で、PCM、ファイル操作、プラグイン、画面などの基本試験 17 グループが通過した。仮想ディスプレイで自作の VST2 と VST3 の編集窓を開き、状態の保存と再読込も確認した。物理デバイスの接続試験は含まない。

[cf3e8d9](https://github.com/geekjapan/NDMS/commit/cf3e8d973926562da2cf5cf12ad58243b59f7f8f) で PCM、プラグイン、画面など 16 グループを再試験した。通信と物理サウンドデバイスを切り離した Debian 12 arm64 で、一般ユーザーによるスクリプトの編集・照会は 65 件通過。隔離ワーカー 19 件、Linux 固有 2 件、スクリプトライブラリ 3 件も個別に実行した。試験の重複があるため、グループ数と合算しない。

ノート編集の `p05`、`note_geometry`、`note_journal`、`note_starts` は計 37 件通過。別枠の `p05_commit_and_undo_one_thousand_note_moves` はリリースビルドで初回と 20 回の計測を行い、全ウォーム測定が確定 20 ms、Undo 後の取得まで 100 ms の上限内だった。固定版との時間比較は Mac の記録を参照。

## 依存関係

- ビルドには OS 側の C/C++ ツールチェーンと `pkg-config libasound2-dev libwayland-dev libxkbcommon-dev libegl-dev libgl-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev` を使う。公式の `rust:1.95.0-bookworm` コンテナで、依存をキャッシュした後は `cargo build --release --offline --locked -p ndms-cli -p ndms-desktop -p ndms-plugin-host -p ndms-script-host` を実行する。
- 実行には glibc、`libstdc++6`、`libgcc-s1` と ALSA の共有ライブラリが必要。ALSA のパッケージは Debian 12 で `libasound2`、Ubuntu 24.04 で `libasound2t64`。X11 でデスクトップを開くには `libx11-6 libxcb1 libxkbcommon-x11-0 libxcursor1 libxfixes3 libxi6 libxrandr2 libgl1 libegl1` も必要。XKB は起動時に動的に読み込まれるため、`ldd` や `--version` だけでは不足を検出できない。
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

## 仮想入出力と画面

[5352d7b](https://github.com/geekjapan/NDMS/commit/5352d7b396c9a421802b267e0d9f711c1a4a4870) の arm64 版で、既定出力がない状態から PulseAudio の仮想出力を接続し、アプリを再起動せずに再試行した。切替前後とも位置は 0.256 拍で、切替後に 48 kHz で再生が進んだ。[録音試験](../../tools/abi/virtual_audio/README.md)では 730 Hz から 1,130 Hz に切り替えた信号を取り込み、87,599 フレームの生のテイクに余分な無音や位相の飛びを検出しなかった。通知のない入力欠損の長さは特定できない。

X11 と Wayland（Weston 10）で、ミキサーの分離と復帰、ファイル選択の取消、最大化、全画面、終了を確認した。Weston ではタイトルバーを操作した後に作業領域をクリックしてから F11 を押した。最大化と全画面の切替をそれぞれ 7 回確認した。Xvfb では C と固定版の .NET クライアントからプラグインの編集窓も開閉した。[ABI の測定範囲](README.md#元版クライアントの検証)も参照。

### 2 台の仮想出力で表示倍率を切り替える

[746fa2b](https://github.com/geekjapan/NDMS/commit/746fa2bd9df2c0daa7f99fac1812cf402edcfbdc) の Linux arm64 版を、ホストの画面を共有せずに Sway の Wayland 仮想出力で起動した。論理サイズはどちらも 1,520 × 1,000。左を等倍、右を 2 倍にした。

1. [等倍の画面](p08-scale1.png)でクリップを選択すると、本体の色が RGB (41, 56, 57) から (53, 77, 76) に変わった。
2. 同じ窓を右へ移すと、出力は 3,040 × 2,000 になり、選択色が保たれた。
3. 仮想ポインターで右のトラックをクリックすると選択色が消えた。続いてクリップをクリックすると、[2 倍の画面](p08-scale2.png)で選択色が戻り、インスペクターも切り替わった。

音声機器とセッションバスを渡さない状態で、無音出力の表示とファイル選択用の Zenity が開くことも確認した。選択を取り消して元の曲に戻り、アプリを終了した。物理モニターや macOS、Windows での倍率変更は別途確認が必要になる。

### 日本語入力と読み上げ

[12e48c0](https://github.com/geekjapan/NDMS/commit/12e48c0511c269787377d89169bc87822f83a5e5) の Linux arm64 リリース版を Xvfb と Openbox で動かした。IBus 1.5.27 と Mozc 2.28 を使い、先頭トラックの名前を変更した。ひらがな入力で `nihongo`、Space、Enter と入力して「日本語」に変換し、ダイアログがまだ開いている状態からもう一度 Enter で適用した。[録画](p08-ime.mp4)の後に Undo で `Channel 001` に戻った。表示位置は先頭で止まっていた。音声出力がない環境のため、再生ショートカットの抑制は [egui の入力試験](https://github.com/geekjapan/NDMS/commit/90cec27a91e617a7f9dff42b1c1b5c34c865f5d7) でも確認した。

ゲインにフォーカスを移すと、AT-SPI から現在値 0.75 と範囲 0〜1.5 を取得できた。Orca 43.1 の読み上げ記録は `Channel 001 gain, linear multiplier value 0.75 spin button.` だった。Speech Dispatcher と eSpeak の出力先は ALSA の null デバイスで、聴感は未確認。

### 100 トラックの入力と描画

音声機器とホストの表示を共有しない Linux 環境で、Python 3.11 以上、Xvfb、xauth、Openbox、wmctrl、libX11、libXtst と Mesa の llvmpipe を使う。リポジトリのルートから次のコマンドを実行する。

```sh
python3 tools/perf/desktop_x11.py target/release/ndms-desktop > /tmp/ndms-x11.json
```

[測定ツール](../../tools/perf/desktop_x11.py)が一時的な 100 トラックの曲と専用の X サーバーを作成する。Arrangement のミュートを XTest でクリックしてから、ポインターのないミキサー側のボタンが切り替わるまでを 100 回測る。約 1 ms ごとに画素を確認し、昇順で 95 番目を p95 とする。起動時間はプロセスの開始から初回の変更が見えるまで。変更を破棄して終了し、元のファイルが同じことも検査する。

同じバイナリと曲で測定した結果を ms で示す。p95 が 50 ms、または初回の変更が 3,000 ms を超えると JSON を出力して終了コード 1 を返す。

| Docker の CPU 条件 | 初回の変更 | 中央値 | p95 | 最大 | 暫定上限 |
|---|---:|---:|---:|---:|---|
| 14 vCPU、追加制限なし | 240.13 | 31.20 | 38.23 | 57.46 | 適合 |
| 同じ VM で `--cpus 2` | 226.33 | 71.19 | 98.37 | 129.20 | 超過 |

各条件 1 組。X11 の仮想画面を観測しており、実機のディスプレイ遅延や固定版との相対差は含まない。2 CPU 分の割り当てと物理 2 コアの挙動は区別する。バイナリの SHA-256 は `d7923472715f8676bd3671d242487bf1890848c6e92c89f886adfca7c68b8342`。

## 配布形式ごとの再試験

- [5352d7b](https://github.com/geekjapan/NDMS/commit/5352d7b396c9a421802b267e0d9f711c1a4a4870) の AppImage を arm64 と x86_64 で展開、照合し、一般ユーザーで `--appimage-extract-and-run` を使った。x86_64 の起動部には QEMU を使った。両方で 64、128、512 フレーム処理の基準 PCM が一致し、WAV の取込、保存、再読込と Xvfb での表示、終了を確認した。
- [7aafff1](https://github.com/geekjapan/NDMS/commit/7aafff168433ffdb34b327153f730bbd51092c2e) の Nix パッケージを Nixpkgs `ff8c1669a92f` でビルド。分離したプラグインホストが XCB の間接依存を解決できるようにした。両構成で同じ PCM、WAV、表示の試験に加え、自作 VST2 と VST3 のゲインを 0.25 から 0.75 に変え、再起動後に値が戻ることを確認した。同梱の告知には Cargo の依存先が arm64 で 380 件、x86_64 で 381 件あり、両方に Signalsmith 関連 3 件も収録した。
- [実行条件と制約](https://github.com/geekjapan/NDMS/issues/31#issuecomment-8111715989)として、Nix ではコンテナ内の `/run/opengl-driver` に対応する Mesa を用意した。物理機での FUSE マウント、署名、インストールと更新の一巡は未実施。

## 初回の実測結果

| 環境 | 確認できた操作 |
| --- | --- |
| Debian 12 arm64、ネイティブ、glibc 2.36 | CLI の基準 PCM、Xvfb でプロジェクトを開いてトラックを追加・取り消し、AppImage の直接起動と展開後の起動 |
| Debian 12 x86_64、エミュレーション、glibc 2.36 | CLI の基準 PCM、Xvfb で同じ GUI 操作、AppImage の展開後の起動 |
| Ubuntu 24.04 x86_64、エミュレーション、glibc 2.39 | 同じ x86_64 AppImage を展開し、CLI の基準 PCM と Xvfb で同じ GUI 操作 |

両アーキテクチャで CLI とデスクトップは最大 `GLIBC_2.35`、同梱する 3 本の補助実行ファイルは最大 `GLIBC_2.34` を要求した。検証環境の x86_64 エミュレーターは静的 PIE の type-2 ランタイムを `Exec format error` で拒否した。x86_64 の AppImage 直接起動は実機での確認が残る。

[1c32b17](https://github.com/geekjapan/NDMS/commit/1c32b17e478c9f1c045ad14ed4db708c83dee936) の Ubuntu 24.04 x86_64 試験では、最初の実行で 12 項目中 11 項目が通過した。残りはデスクトップの画面表示で、実行環境に `libXcursor.so.1` がなかった。X11 の共有ライブラリを追加した環境で同じバイナリを再実行し、表示と終了を含む 12 項目が通過した。[04ce385](https://github.com/geekjapan/NDMS/commit/04ce3853c2199aa6b78daf704ac8e1b4cd4b62e6) の Linux arm64 でも、合成音源と自作プラグインを使う 14 項目が通過した。

## プラグインの編集と再読込

[f84b227](https://github.com/geekjapan/NDMS/commit/f84b22738a631e441521f60627e86ebae6e5406e) の [再読込試験](../../tools/abi/portable_editor_probe.md)で、Linux arm64 の Xvfb 上で自作 VST2 と VST3 を操作した。保存直後にエンジンをリセットし、未承認での再起動を拒否した後、承認し直してゲイン 0.25 とその出力を確認した。編集窓を開き直して 0.75 に変更でき、終了後にワーカーは残らなかった。

同じホストとプラグインを使う別のキー入力試験では、ウィンドウマネージャーのない Xvfb で VST3 のキーが 2 回とも戻らなかった。Openbox を起動した環境では VST2・VST3 の両方で押下と解放が届いた。親画面へのフォーカス復帰も Openbox で確認した。
