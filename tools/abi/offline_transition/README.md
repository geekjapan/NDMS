# Offline transition ABI

Use the pinned Nota checkout at `ea4778c2d0b1048340542d955fdaec28642636e7` and the
library recorded in its capture. Run these commands from the NDMS repository root
on macOS arm64. Point `nota` to that checkout, `original` to the captured
`libnota_engine.dylib`, and `rust` to the ndms-ffi build.

```sh
work=$(mktemp -d)
nota_modules="$nota/src/native/nota.engine/modules"
libdir=$(dirname "$original")

clang++ -std=c++20 -Wall -Wextra -Werror -dynamiclib \
  -I"$nota_modules/c_abi/include" -I"$nota_modules/io/include" \
  -I"$nota_modules/dsp/include" -I"$nota_modules/core/include" \
  tools/abi/offline_transition/nota_null_drivers.cpp \
  "$original" "$libdir/libnota_io.dylib" -Wl,-rpath,"$libdir" \
  -o "$work/nota-null-drivers.dylib"

TMPDIR="$work" python3 -B tools/abi/offline_transition/probe.py "$original" \
  --native --null-drivers "$work/nota-null-drivers.dylib"
TMPDIR="$work" python3 -B tools/abi/offline_transition/probe.py "$rust"
mkdir -p "$work/config"
TMPDIR="$work" NOTA_DATA_DIR="$work/config" cargo +1.95.0 test --offline --locked \
  -p ndms-ffi offline_transition_with_silent_output
```

The macOS fixture installs Nota's Null audio and MIDI drivers before engine
creation. It checks that the probe uses the original library linked by the
fixture before permitting backend start. The Rust test opens the software output
clock through Rust and tests the exported C entry points. The probe also checks
playhead advancement at the default rate, after a mode switch, and after an
explicit render rate. Every render check uses guard samples.

All 31 shared cases use the same expectations for both libraries. At
48,000.5 Hz and 0.5 Hz the probe checks the mode setter, explicit and implicit
rendering, sample guards and the published beat. A NaN argument to
`render_offline_at` keeps the current rate, including after a fractional render.
A seek, stop or play request leaves both transport getters unchanged until
the next callback publishes the new position and playback state.
The Rust tests also check the rendered stereo samples, a fractional loop
landing, the MIDI deadline, the metronome and a freeze round trip.

Physical devices and WAV file headers use integer sample rates. VST2 requires
an integer rate. The fractional VST3 worker test uses a local fixture to
observe the rate passed to the processor. Each processor's rate and buffer
limits still apply.

The native probe records another 20 cases with Null drivers. The separate Rust
test uses a software device. A paused restart keeps the sample position of a
completed render, even when the device rate changes. A seek that has yet to
render keeps its target beat across restart. During playback a finite, nonnegative mode switch
returns `AlreadyRunning` even for a fractional or oversized rate. Negative
values, NaN and infinities return `InvalidArg`. After the control run the
two fixtures resume at their respective device rates (44,100 and 48,000 Hz).

After an inactive mode switch to a different rate, both playhead getters retain
the beat last published by a callback. The next successful render publishes
the frame position at the new rate. While a backend runs, the original explicit offline render
changes the transport clock before returning silence, so the test sees the new
rate after the backend stops. Rust keeps the live clock and the rate after stop
at the device rate. The original header requires stopping the backend before
that explicit call.

## 同じレートで VST3 の処理モードを切り替える

macOS で自作の試験プラグインだけを使う。既定の Note と ModeNote は同じクラス ID を使うので、実行中のアプリや既存のカタログに登録しない。プラグインの編集窓と音声機器は使用しない。

```sh
set -eu
dir=$(mktemp -d)
dir=$(cd "$dir" && pwd -P)
export CARGO_NET_OFFLINE=true
for option in --mode --mode-instrument --instrument; do
    sh apps/plugin-host/tests/fixtures/build-macos.sh "$dir" "$option"
done
cargo build --release --locked -p ndms-plugin-host --bin ndms-plugin-host
export NDMS_TEST_HOSTED_WORKER="$(pwd)/target/release/ndms-plugin-host"
export NDMS_TEST_RACK_EFFECT_WORKER="$NDMS_TEST_HOSTED_WORKER"
export NDMS_TEST_VST3_INSTRUMENT="$dir/NDMS Note.vst3"
export NDMS_TEST_VST3_MODE="$dir/NDMS Mode.vst3"
export NDMS_TEST_VST3_MODE_NOTE="$dir/NDMS ModeNote.vst3"
export NOTA_DATA_DIR="$dir/data"
mkdir "$NOTA_DATA_DIR"
cargo test --release --locked -p ndms-plugin-host --test vst3_mode_latency -- vst3_processing_mode_updates_reported_latency --ignored
cargo test --release --locked -p ndms-engine --test hosted_processing_mode -- --ignored
cargo test --release --locked -p ndms-ffi --lib -- plugin_host::runtime::track_effect::tests::mode:: --ignored --test-threads=1
```

既定の Cargo 出力先を前提とする。試験の実行件数は順に 1 件、1 件、2 件。先頭の試験ではホストが報告する遅延が 0 → 16 → 16 → 0 → 0 フレームになる。次の試験では処理単位 64 フレームを含め、キャプチャの遅延とインパルスの位置が通常時 64、書き出し時 80 で一致する。最後の試験では 48 kHz のままトラック、マスター、ラックを個別に検査する。通常時の出力は正、書き出し時は負、通常モードに戻すと元の正の値になる。フリーズ開始後に処理モードを変更しようとすると `AlreadyRunning` が返り、保存した FRT1 の補正値と実際のインパルス位置が一致する。

旧 v3 ワーカーでは切替後の遅延を取得できない。旧版が認識できる形式で切り替え、読込時の遅延を保持する。上記の環境で [c0c06c3](https://github.com/geekjapan/NDMS/commit/c0c06c3d7225fdf2fc5d135fbde5ca1224d48820) からビルドした `ndms-plugin-host` の絶対パスを `NDMS_TEST_LEGACY_V3_WORKER` に指定し、次の試験で新クライアントとの通信を確認できる。

```sh
cargo test --release --locked -p ndms-plugin-host --test vst3_mode_latency -- legacy_v3_worker_accepts_mode_changes_without_latency_reports --ignored
```
