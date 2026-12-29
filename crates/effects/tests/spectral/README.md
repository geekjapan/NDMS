# Generate the pinned spectral reference

Use Nota commit `ea4778c2d0b1048340542d955fdaec28642636e7` and the native
libraries built from that commit. The reference was verified on ARM64 macOS
with the Release build and Apple Accelerate FFT. Nota's `BUILD.md` describes
the native build prerequisites and how to supply cached dependencies offline.

Set `NOTA_SRC` to the local Nota checkout and `NOTA_BUILD` to its native
CMake build directory. From the NDMS checkout, verify the revision and locate
the headers.

```sh
git -C "$NOTA_SRC" rev-parse HEAD
nota_engine="$NOTA_SRC/src/native/nota.engine"
```

If the native libraries have yet to be built, configure and build the devices
target with the cached dependencies available.

```sh
cmake -S "$nota_engine" -B "$NOTA_BUILD" -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_OSX_ARCHITECTURES=arm64 -DNOTA_UNIVERSAL_BINARY=OFF \
  -DNOTA_BUILD_TESTS=OFF -DNOTA_ENABLE_LTO=OFF
cmake --build "$NOTA_BUILD" --target nota_devices
```

Compile the driver, generate fixtures in a fresh directory, and run the
existing ignored comparison.

```sh
work="$(mktemp -d)"
mkdir "$work/pcm"
clang++ -std=c++20 -O2 \
  -isystem "$nota_engine/modules/dsp/include" \
  -isystem "$nota_engine/modules/math/include" \
  -L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" \
  crates/effects/tests/spectral/oracle.cpp -lnota_devices -lnota_dsp \
  -o "$work/spectral-oracle"
"$work/spectral-oracle" "$work/pcm"
NDMS_SPECTRAL_NATIVE_PCM="$work/pcm" cargo +1.95.0 test --release --offline --locked \
  -p ndms-effects --test spectral -- matches_pinned_native_waveforms --ignored --exact --nocapture
```

The driver generates 54 files of interleaved stereo little-endian float32 PCM
at 48 kHz in 128-frame blocks. Strata, Prism, Lens, Vocoder and the four Shifter
cases each use 4,096 synthetic frames. The 46 Fusion cases each use 16,384
synthetic frames and a generated sidechain. All rendering is headless. Keep
generated PCM and native libraries outside the repository.

## Live Fusion switches on Linux

The smaller switch driver builds directly from the same pinned engine sources.
Use the Signalsmith headers already vendored in NDMS and a little-endian host.

```sh
mkdir -p target
modules="$nota_engine/modules"
g++ -std=c++20 -O2 -ffunction-sections -fdata-sections -Wl,--gc-sections \
  -I"$modules/devices/src" -I"$modules/dsp/include" -I"$modules/math/include" \
  -I"$modules/core/include" -Icrates/clip/vendor \
  crates/effects/tests/spectral/fusion_switch.cpp \
  "$modules"/devices/src/effects/fusion/*.cpp "$modules/math/src/RealFft.cpp" \
  "$modules/dsp/src/Device.cpp" "$modules/dsp/src/primitives/SvfFilter.cpp" \
  "$modules/dsp/src/rt/SilenceGate.cpp" -o target/fusion-native
target/fusion-native >target/fusion-switch.pcm
NDMS_FUSION_SWITCH_PCM="$PWD/target/fusion-switch.pcm" cargo test --locked --offline \
  -p ndms-effects --test spectral compare_pinned_fusion_switches -- --ignored --nocapture
```

The two 74,880-frame stereo streams exercise the latency-compensated dry path
and a synthetic AUX input with transient processing. The test checks all 15
intervals independently, including cancelled warm-up and a change during the
fade. Different FFTs can disagree on the sign of zero in an exactly odd first
window. A second period on the left channel avoids that ambiguity for the
cross-backend comparison. The regular block-size test also runs the symmetric
case and checks identical output on the same backend.
