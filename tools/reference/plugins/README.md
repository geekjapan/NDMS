# Compare Nota and NDMS plug-in processing

On macOS, use the default, self-built VST2 and VST3 gain fixtures from
[`apps/plugin-host/tests/fixtures/build-macos.sh`](../../../apps/plugin-host/tests/fixtures/build-macos.sh).
Load the same fixture in the pinned Nota backend and a fresh `ndms-plugin-host`.
Use trusted local binaries and an empty scratch directory.

Set `ndms` to the absolute path to the NDMS checkout and `scratch` to the
absolute path to the scratch directory. Set `nota` to the absolute path to the
Nota checkout at `ea4778c2d0b1048340542d955fdaec28642636e7`. Set `nota_build` to
the directory that contains that checkout's `libnota_pluginhost.dylib` and its
sibling libraries. Set `worker` to the absolute path to `ndms-plugin-host` built
from the NDMS checkout.

```sh
mods="$nota/src/native/nota.engine/modules"
probes="$ndms/tools/reference/plugins"
clang++ -std=c++20 -Wall -Wextra -Werror \
  -I"$mods/pluginhost/include" -I"$mods/dsp/include" \
  -I"$mods/math/include" -I"$mods/core/include" \
  "$probes/nota_backend.cpp" -L"$nota_build" -lnota_pluginhost \
  -Wl,-rpath,"$nota_build" -o "$scratch/nota_backend"

cd "$scratch"
python3 "$probes/compare.py" VST2 "$gain_vst2" "$scratch/nota_backend" "$worker"
python3 "$probes/compare.py" VST3 "$gain_vst3" "$scratch/nota_backend" "$worker"
```

Set `gain_vst2` to the path to the fixture dylib and `gain_vst3` to the path
to the fixture bundle, as printed by `build-macos.sh`. Each invocation emits a
JSON record after verifying native IDs, zero plug-in latency, and an exact
match for all 128 stereo frames at 48 kHz against the fixture's expected gain.

The Nota probe calls the public backend registry directly. This keeps the
macOS engine's `PluginHostImpl` window initialization outside the DSP test.
VST3 identity is the loaded class's JUCE UID hash in Nota and its full FUID in
NDMS. For VST2, Nota reads the native UID into its state header and NDMS
reports it in the worker's open reply. The comparison covers offline plug-in
processing for those two fixtures. Engine routing, live audio, editor
windows, and other plug-ins are outside its scope.

## Check the instrument workers on macOS

Build the synthetic instruments in a fresh directory. These tests run without
editor windows, installed Audio Units or an audio interface.

```sh
cd "$ndms"
builder=apps/plugin-host/tests/fixtures/build-macos.sh
vst2=$(sh "$builder" "$scratch" --vst2-instrument) &&
au=$(sh "$builder" "$scratch" --au-instrument) &&
NDMS_TEST_VST2_INSTRUMENT_FIXTURE="$vst2" \
NDMS_TEST_AU_INSTRUMENT_FIXTURE="$au" \
cargo test --locked -p ndms-plugin-host --test vst2_instrument --test au_instrument -- --ignored
```

The tests check MIDI timing and state restoration. The AU scanner must also
exclude three declared classes that lack a factory, MIDI input or rendering.
These are NDMS worker tests. They do not compare a third-party instrument
against Nota.
