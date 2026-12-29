# Compare Chamber impulse responses with the pinned loader

The oracle compiles Nota's Chamber and audio file sources at commit
`ea4778c2d0b1048340542d955fdaec28642636e7` without changes. It registers one
decoder of its own, for the synthetic float32 WAV files that the test writes,
because Nota's codecs need dr_libs. Set `NOTA_SRC` to the local Nota checkout
and run these commands from the NDMS root on Linux.

```sh
modules="$NOTA_SRC/src/native/nota.engine/modules"
g++ -std=c++20 -O2 -ffunction-sections -fdata-sections -Wl,--gc-sections \
  -I"$modules/devices/src" -I"$modules/dsp/include" -I"$modules/math/include" \
  -I"$modules/core/include" -I"$modules/media/include" -I"$modules/media/src" \
  -Icrates/clip/vendor crates/ffi/tests/chamber/oracle.cpp \
  "$modules"/devices/src/effects/chamber/*.cpp \
  "$modules"/math/src/{RealFft,CpuFeatures}.cpp "$modules/dsp/src/Device.cpp" \
  "$modules/dsp/src/primitives/Convolution.cpp" "$modules/dsp/src/rt/SilenceGate.cpp" \
  "$modules"/media/src/{AudioFile,AudioCodecRegistry,SampleBuffer,StreamingAudioSource}.cpp \
  "$modules/media/src/codecs/PathUtils.cpp" -pthread -o target/chamber-oracle
NDMS_CHAMBER_ORACLE="$PWD/target/chamber-oracle" cargo test --release --locked --offline \
  -p ndms-ffi --lib chamber_files_match_the_pinned_loader -- --ignored --nocapture
```

The test covers files with 1 to 6 and 8 channels, leading silence at and below
-60 dB, a response longer than twenty seconds, a file where only a discarded
channel sounds, and files the loader refuses. The saved state must be equal
byte for byte. The PCM may differ by less than 1e-6, because the two sides use
different FFT libraries. This build uses the Signalsmith FFT vendored in NDMS
in place of the PFFFT or Accelerate backend of a Nota release.
