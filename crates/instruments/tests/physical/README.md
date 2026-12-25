# Physical and Pendulum reference captures

The two capture programs use the built-in instruments from Nota revision
`ea4778c2d0b1048340542d955fdaec28642636e7`. Each `.bin` is the original
instrument's state, in little-endian parameter order. Each `.f32le` is the
corresponding interleaved stereo output at 48 kHz, without track processing.

- Physical `default` uses one mallet strike. `serial` uses two resonator
  banks, filtered noise, a mono retrigger, and per-note expression.
- Pendulum `default` uses one key press at a fixed tempo. `cluster` uses
  simultaneous test keys, reverse motion, scale snapping, FM, and a tempo change.

Set `NOTA_SOURCE` to the pinned checkout and `NOTA_BUILD` to its macOS release
build. Run from the NDMS root to regenerate the captures in a temporary directory
and compare them with the checked-in data.

```sh
nota_modules="$NOTA_SOURCE/src/native/nota.engine/modules"
out=$(mktemp -d)
for device in physical pendulum; do
	mkdir "$out/$device"
	c++ -std=c++20 -O2 \
		-I"$nota_modules/devices/include" -I"$nota_modules/dsp/include" \
		-I"$nota_modules/media/include" -I"$nota_modules/math/include" -I"$nota_modules/core/include" \
		"crates/instruments/tests/$device/capture.cpp" \
		-L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" -lnota_devices -lnota_dsp -lnota_media \
		-o "$out/$device/capture"
	"$out/$device/capture" "$out/$device"
	for fixture in "$out/$device/"*.bin "$out/$device/"*.f32le; do
		cmp "$fixture" "crates/instruments/tests/$device/$(basename "$fixture")"
	done
done
```

Run `cargo test -p ndms-instruments --test physical --test pendulum` to compare
the Rust output against the captures.
