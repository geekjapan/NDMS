# Rhythm reference captures

The captures call Rhythm through the built-in registry of Nota at revision
`ea4778c2d0b1048340542d955fdaec28642636e7`. The fixture contains eight isolated
synth-pad hits and a separate kick-pad test with a reversed stereo impulse buffer
and Utility. The states are emitted by the native instrument. All PCM uses
48 kHz, stereo, little-endian float32.

Build the pinned native code in Release. Use the compile command in
[the P13 instrument reference instructions](../reference/README.md) with
`crates/instruments/tests/rhythm/capture.cpp`. Run the resulting binary with an
empty output directory. Compare the regenerated files to this directory, then
run `cargo test -p ndms-instruments --test rhythm`.
