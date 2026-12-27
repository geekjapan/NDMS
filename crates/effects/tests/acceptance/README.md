# Saturation and FFT acceptance captures

Build with the local Release libraries from Nota commit
`ea4778c2d0b1048340542d955fdaec28642636e7`. Set `NOTA_SRC` and
`NOTA_BUILD` to absolute paths and run from the NDMS root.

```sh
modules="$NOTA_SRC/src/native/nota.engine/modules"
work="$(mktemp -d)"
c++ -std=c++20 -O2 -Wall -Wextra -Wpedantic \
  -I"$modules/devices/include" -I"$modules/dsp/include" \
  -I"$modules/core/include" -I"$modules/math/include" \
  crates/effects/tests/acceptance/native.cpp \
  -L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" -lnota_devices -lnota_dsp \
  -o "$work/native"
for kind in 6 8 12 17 27 29; do
  "$work/native" "$kind" > "$work/$kind.pcm" || exit 1
done
NDMS_P18_NATIVE_PCM="$work" cargo +1.95.0 test --offline --locked \
  -p ndms-effects --test color overloaded_saturation_matches_pinned_native_response \
  -- --exact --nocapture
NDMS_P18_NATIVE_PCM="$work" cargo +1.95.0 test --offline --locked \
  -p ndms-engine --test insert_effects fft_inserts_keep_native_peaks_and_compensation_at_64_128_and_512_frames \
  -- --exact --nocapture
```

Each capture is 8,192 synthetic stereo float32 frames at 48 kHz. The capture
runs the native devices in 128-frame blocks. The FFT test compares the
native device PCM with the routed wet signal and a separate dry impulse
shifted by the native device latency. The FFT source has a silent preroll
so the arrangement's automatic clip fade does not alter the input.
