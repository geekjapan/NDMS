# Twin reference captures

The captures call Twin through the built-in registry of Nota at revision
`ea4778c2d0b1048340542d955fdaec28642636e7`. Each capture plays one synthetic
note. The presets exercise the default 2× oversampled path at 48 kHz, a 96 kHz
morph with two oscillators and both filters, the 48 kHz Chorus–Delay–Reverb
chain, and a saved single-step pattern with a cutoff motion lane. The PCM is
stereo little-endian float32.

Build the pinned native code in Release. Use the compile command in
[the P13 instrument reference instructions](../reference/README.md) with
`crates/instruments/tests/twin/capture.cpp`. Run the resulting binary with an
empty output directory. Compare the regenerated files to this directory, then
run `cargo test -p ndms-instruments --test twin`.

## Voice steal

`steal.f32le` is the right channel of the 100 frames after a thirteenth note
takes over a voice of a Twin that went from Single to Layer 32 frames before.
