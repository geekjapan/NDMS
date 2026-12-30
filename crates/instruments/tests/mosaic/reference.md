# Grain and Mosaic reference data

The checkpoints were captured at Nota revision `ea4778c2d0b1048340542d955fdaec28642636e7`. Each file keeps every 37th frame of an 8,192-frame stereo float32 render at 48 kHz. The render plays one note at velocity 100 and releases it at frame 4,096. `grain/legacy-params.bin` is the factory state prefix before Dry/Wet. `legacy-state.bin` is the native MOSC v1 state containing a key-restricted forward loop and release trigger. `oracle.sf2` contains a synthetic periodic signal for the ping-pong, sample offset and extent checks.

To regenerate, set `NOTA_SOURCE` and `NOTA_BUILD` to the pinned native checkout and release build. Run from the NDMS root on macOS.

```sh
fixtures="$PWD/crates/instruments/tests"
out=$(mktemp -d)
modules="$NOTA_SOURCE/src/native/nota.engine/modules"
objects="$NOTA_BUILD/modules/devices/CMakeFiles/nota_devices.dir/src/instruments"
cp "$fixtures/mosaic/oracle.sf2" "$out/"
cd "$out"
python3 - <<'PY'
import struct
import wave
with wave.open("oracle.wav", "wb") as sample:
    sample.setnchannels(2)
    sample.setsampwidth(2)
    sample.setframerate(32000)
    sample.writeframes(b"".join(
        struct.pack("<hh", (i % 13 - 6) * 1024, (i % 17 - 8) * 1024)
        for i in range(2048)
    ))
PY
c++ -std=c++20 -O3 "$fixtures/mosaic/capture.cpp" \
    -I"$modules/devices/src" -I"$modules/dsp/include" \
    -I"$modules/media/include" -I"$modules/math/include" \
    -I"$modules/core/include" -I"$modules/soundfont/include" \
    "$objects/grain/GrainSynth.cpp.o" "$objects/mosaic/Mosaic.cpp.o" \
    "$objects/mosaic/MosaicProgram.cpp.o" \
    -L"$NOTA_BUILD" -Wl,-rpath,"$NOTA_BUILD" \
    -lnota_dsp -lnota_media -lnota_soundfont -lnota_core -o capture
./capture
python3 - <<'PY'
from pathlib import Path
for native in Path(".").glob("*-native.f32le"):
    pcm = native.read_bytes()
    checkpoints = b"".join(pcm[i:i + 8] for i in range(0, len(pcm), 37 * 8))
    Path(native.name.replace("-native", "-checkpoints")).write_bytes(checkpoints)
PY
cmp grain-v0.bin "$fixtures/grain/legacy-params.bin"
cmp mosaic-v1.bin "$fixtures/mosaic/legacy-state.bin"
for name in grain grain-dry; do
    cmp "$name-checkpoints.f32le" "$fixtures/grain/$name-checkpoints.f32le"
done
for name in mosaic mosaic-sf2; do
    cmp "$name-checkpoints.f32le" "$fixtures/mosaic/$name-checkpoints.f32le"
done
```

Run `cargo test -p ndms-instruments --test grain --test mosaic` against those checkpoints.

## Replaced programs

`swap.cpp` renders `crossfade`, `crossfade-limited`, `swap` and `limit` at the same revision, with the same 37-frame checkpoints. It makes its two samples itself, so it needs no codec. Build it with Clang C++20 and `-ffp-contract=off`. Include every `modules/*/include` directory and `modules/devices/src`. Link `modules/devices/src/instruments/mosaic/*.cpp`, `modules/dsp/src/{Instrument,Capabilities,Device}.cpp`, `modules/dsp/src/{capabilities,rt}/*.cpp`, `modules/media/src/SampleBuffer.cpp` and `modules/soundfont/src/{Sf2Samples,Sf2Reader}.cpp`. Run it in a directory that holds an `oracle.wav` and an `other.wav`; only their names count.
