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

The fixed ABI accepts positive fractional rates and treats a NaN argument to
`render_offline_at` as retaining the current rate. NDMS keeps its finite,
whole-number rate validation. The probe records the observed results separately.

After an inactive mode switch to a different rate, the original direct playhead
getter retains the beat last published by a callback. Rust immediately exposes
the frame position at the new rate. The two getters agree after the next render
in the probe. While a backend runs, the original explicit offline render
changes the transport clock before returning silence, so the test sees the new
rate after the backend stops. Rust keeps the live clock and the rate after stop
at the device rate. The original header requires stopping the backend before
that explicit call.
