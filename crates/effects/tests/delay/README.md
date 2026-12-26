# Delay native reference capture

Build the driver on macOS with a C++20 compiler. Use Nota source at commit
`ea4778c2d0b1048340542d955fdaec28642636e7` and its Release native build with
`libnota_devices.dylib`, `libnota_dsp.dylib`, and their dependent libraries
in the build directory. Use a compiler targeting the same architecture as
the libraries.

Set `NOTA_SRC` to the Nota checkout and `NOTA_BUILD` to the native build
directory. Use absolute paths. Run these commands from the NDMS root.

```sh
modules="$NOTA_SRC/src/native/nota.engine/modules"
oracle_dir="$(mktemp -d)"
c++ -std=c++20 -O2 -Wall -Wextra -Wpedantic \
  -I"$modules/devices/include" -I"$modules/dsp/include" \
  -I"$modules/core/include" -I"$modules/math/include" \
  crates/effects/tests/delay/native_oracle.cpp \
  -L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" -lnota_devices -lnota_dsp \
  -o "$oracle_dir/native_oracle"

NDMS_DELAY_ORACLE="$oracle_dir/native_oracle" \
  cargo test --locked --release -p ndms-effects --test delay \
  compares_to_pinned_native_device -- --ignored --exact --nocapture
```

The Rust test invokes the driver once per case with the device kind, sample
rate, frame count, scenario number, and any index/value parameter overrides.
The driver runs the built-in C++ device on synthetic stereo blocks and writes
interleaved little-endian 32-bit float PCM to stdout. The capture opens no
audio device.
