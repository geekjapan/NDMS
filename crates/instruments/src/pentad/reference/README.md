# Operator and Pentad native references

The captures come from Nota revision `ea4778c2d0b1048340542d955fdaec28642636e7`,
using the built-in instrument registry and Release libraries on macOS arm64.
Every `.bin` is the instrument's native `getState()` result. Each stereo
little-endian float32 capture has 1024 frames with one A4 struck at
frame 17 at velocity 91/127 and released at frame 273. No track or master
processing is applied. Captures use 48 kHz except Pentad 3, which uses 96 kHz.

- Operator 0 is the factory init. Operator 1 exercises split FM routing,
  feedback, semitone tuning, a shaped release, and the high-pass filter.
- Pentad 0 is the factory init. Pentad 1 exercises hard sync, a mixed
  waveform, PWM, and a shaped filter release. Pentad 2 switches to four
  times oversampling, two-voice unison, and bass compensation. Pentad 3
  exercises the 96 kHz single-rate path, seeded pink noise, audio-rate filter
  modulation and a tempo-synced LFO from beat 3.125 at 120 BPM.

To regenerate, build the pinned Nota revision in Release mode and set
`NOTA_SOURCE` and `NOTA_BUILD` to its source and build directories. From
the NDMS root, run:

```sh
modules="$NOTA_SOURCE/src/native/nota.engine/modules"
out=$(mktemp -d)
c++ -std=c++20 -O2 \
    -I"$modules/devices/include" -I"$modules/dsp/include" \
    -I"$modules/math/include" -I"$modules/core/include" \
    crates/instruments/src/pentad/reference/capture.cpp \
    -L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" -lnota_devices -lnota_dsp \
    -o "$out/capture"
"$out/capture" "$out"
for name in operator0 operator1; do
    cmp "$out/$name.bin" "crates/instruments/src/operator/reference/$name.bin"
    cmp "$out/$name.f32le" "crates/instruments/src/operator/reference/$name.f32le"
done
for name in pentad0 pentad1 pentad2 pentad3; do
    cmp "$out/$name.bin" "crates/instruments/src/pentad/reference/$name.bin"
    cmp "$out/$name.f32le" "crates/instruments/src/pentad/reference/$name.f32le"
done
```
