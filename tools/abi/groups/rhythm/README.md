# Rhythm voice effect ABI probe

The C probe builds against the pinned Nota header and runs against both engines.
The managed probe uses the unchanged Nota.Engine assembly and its public
RhythmMachine and ChainAudioEffect bindings. All WAV and looper data are temporary
synthetic impulses.

The probe verifies the binary state sizing and bytes, transfer between voices,
UTF-8 text buffers, Chamber IR and Strata layer envelopes, Strata layer gain and
mute, and compressor telemetry from a rendered Rhythm kick. The compressor
case includes a bypassed predecessor to verify that telemetry resolves the
original effect slot; it also checks the scalar and history buffer sizes.

Rust persists per-effect binary state in an optional RDS1 trailer after the
native parameter-only Rhythm state. The original managed client can also
transfer these bytes separately via the per-effect capture and restore calls.
The scope and gain reduction telemetry implemented here are for an active
Rhythm voice compressor. File import covers mono and stereo WAV for Chamber.
Source-layer previews cover the loaded Chamber impulse and restored Strata
layers. Strata actions cover gain and mute for a restored layer.
