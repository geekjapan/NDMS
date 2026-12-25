# Monolith, Consort, and Keys reference captures

The fixtures come from the built-in device registry in Nota revision
`ea4778c2d0b1048340542d955fdaec28642636e7`. Each state file contains the
device's normalized little-endian float32 parameters. Each PCM file is stereo
float32 at 48 kHz, with a single synthetic A3 at velocity 91 starting at
frame 17. The sequenced test repeats that pitch to exercise the beat grid and
the digital delay. The captures use no recorded instrument samples.

Build the pinned version in release mode and point `NOTA_SOURCE` and
`NOTA_BUILD` at the source and build directories. Run from the NDMS root.

```sh
nota_modules="$NOTA_SOURCE/src/native/nota.engine/modules"
out=$(mktemp -d)
c++ -std=c++20 -O2 \
  -I"$nota_modules/devices/include" -I"$nota_modules/dsp/include" \
  -I"$nota_modules/media/include" -I"$nota_modules/math/include" \
  -I"$nota_modules/core/include" crates/instruments/tests/synth_devices/capture.cpp \
  -L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" -lnota_devices -lnota_dsp -lnota_media \
  -o "$out/capture"
"$out/capture" "$out"
for fixture in "$out"/*.bin "$out"/*.f32le; do
  cmp "$fixture" "crates/instruments/tests/synth_devices/${fixture##*/}"
done
cargo test -p ndms-instruments --test synth_devices
```
