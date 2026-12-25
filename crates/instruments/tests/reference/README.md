# P13 instrument reference data

The fixture comes from Nota revision `ea4778c2d0b1048340542d955fdaec28642636e7`.
`capture.cpp` calls the two devices through the built-in registry.

- `synth.bin` contains the factory-init state. `synth.f32le` contains a single A4, struck at frame 17 with velocity 91 and released at frame 273.
- `sampler.bin` contains the SLC2 state with the selection set to 25–75%. The input `impulses.f32le` contains five synthetic impulses. The output `sampler.f32le` plays the three within the selection at frames 5, 20, and 68.

All PCM is little-endian stereo float32 at 48 kHz. The fixture has no track or master processing.

To regenerate it on macOS, build Nota in release mode at the pinned revision and set `NOTA_SOURCE` and `NOTA_BUILD` to its source and build directories. Run the following command from the NDMS root.

```sh
modules="$NOTA_SOURCE/src/native/nota.engine/modules"
out=$(mktemp -d)
c++ -std=c++20 -O2 \
	-I"$modules/devices/include" -I"$modules/dsp/include" \
	-I"$modules/media/include" -I"$modules/math/include" -I"$modules/core/include" \
	crates/instruments/tests/reference/capture.cpp \
	-L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" -lnota_devices -lnota_dsp -lnota_media \
	-o "$out/capture"
"$out/capture" "$out"
for name in synth.bin synth.f32le sampler.bin sampler.f32le impulses.f32le; do
	cmp "$out/$name" "crates/instruments/tests/reference/$name"
done
```

Run `cargo test -p ndms-instruments --test p13` to compare the Rust output against these captures.

## Bass and Volt reference data

`capture_p17.cpp` uses the same Nota build. Compile it with the command above by replacing `capture.cpp` and the output name with `capture_p17.cpp` and `capture_p17`. Then run `"$out/capture_p17" "$out"`.

- `bass.bin` and `volt.bin` contain the factory-init parameters. Their PCM files contain one A3 at velocity 91, struck at frame 17 and released at frame 273.
- `volt_modulated.bin` contains a dual-filter patch with stereo unison, drive, a macro, tempo-synced LFO, and an active modulation matrix. Its PCM uses the same note timing and adds opening note pressure and a mod-wheel change at frame 130.

Compare all six captures with `cmp`. Then run `cargo test -p ndms-instruments --test p17_subtractive`.

To time eight sounding voices on the current machine, run:

```sh
cargo test -p ndms-instruments --release --test p17_subtractive \
	eight_voice_subtractive_timing -- --ignored --nocapture
```

The timing test measures instrument preparation and rendering in 128-frame blocks. Preparation reads the state from a temporary Nota bundle.
