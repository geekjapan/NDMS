# Instrument and Drum Rack captures

`instrument-v8.bin` comes from the `racks-v8` fixture in Nota revision
`ea4778c2d0b1048340542d955fdaec28642636e7`. The capture program uses that
blob without changing it and renders one note through its solo chain. The
same program builds and saves the v11 Rack and nested Drum Rack fixtures.

The v11 instrument case splits two synthetic notes across left and right
chains and maps one macro to both instruments. The nested Drum Rack case
plays two pads with embedded synthetic impulses, a shared choke group,
decay, and independent panning. The PCM files contain 512 interleaved
stereo float32 frames at 48 kHz, in little-endian order.

Set `NOTA_SOURCE` to the pinned checkout and `NOTA_BUILD` to its macOS release
build. Run from the NDMS root to regenerate the captures and compare them.

```sh
nota_modules="$NOTA_SOURCE/src/native/nota.engine/modules"
fixtures=crates/racks/tests/instrument
out=$(mktemp -d)
cp "$fixtures/instrument-v8.bin" "$out/"
c++ -std=c++20 -O2 \
	-I"$nota_modules/devices/include" -I"$nota_modules/dsp/include" \
	-I"$nota_modules/media/include" -I"$nota_modules/math/include" -I"$nota_modules/core/include" \
	"$fixtures/capture.cpp" \
	-L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" -lnota_devices -lnota_dsp -lnota_media \
	-o "$out/capture"
"$out/capture" "$out"
for name in instrument-v8.f32le instrument-v11.bin instrument-v11.f32le drum-v11.bin drum-v11.f32le; do
	cmp "$out/$name" "$fixtures/$name"
done
```

Run `cargo test -p ndms-racks --test instrument` to validate playback and
the state round trip.
