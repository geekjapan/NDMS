# P17.07 voice limits and stealing

Run with the pinned Nota ea4778c2 capture receipt and a Rust C ABI library. The
probe checks the original library SHA-256 against the receipt and records both
library hashes. It creates only synthetic audio and MIDI in temporary data
directories. Each engine runs in its own process. No audio device is opened.

```sh
python3 tools/reference/instruments/voice_steal.py /path/capture.json /path/libnota_engine.dylib
```

Use `--kind 17` to run one instrument. The JSON includes the individual results
and the comparison. Any failure exits with status 1.

| Kind | Instrument | Limit | Pinned and Rust allocation |
| --- | --- | --- | --- |
| 2 | Physical | 8 | Idle, then quietest by peak |
| 5 | Aurora | 16 in poly, 1 in mono | Idle, then quietest by amp envelope in poly |
| 6 | Volt | 16 in poly, 1 in mono | Idle, then quietest by amp envelope in poly |
| 7 | Bass | 16 in poly, 1 in mono | Idle, then quietest by amp envelope in poly |
| 8 | Pendulum | 24 internally generated voices, 16 held inputs | Idle, then quietest by envelope |
| 9 | Operator | 12 in poly, 1 in mono | Idle, then quietest by carrier D envelope in poly |
| 10 | Grain | 8 | Idle, then quietest by amp envelope |
| 11 | Flux | 16 | Idle, then quietest by amp envelope |
| 12 | Rhythm | 8 fixed pads | A hit retriggers its own pad. Unmapped notes are ignored. |
| 13 | Monolith | 1 | Low, high, or last note priority among held keys |
| 14 | Pentad | 5, 10, or 16 in poly, 1 in mono | Round-robin or oldest. Oldest selects idle, then oldest releasing, then oldest held with fade. |
| 15 | Consort | 16 in true poly | Idle, then oldest releasing, then oldest held with fade. The other mode assigns notes across the four oscillators. |
| 16 | Keys | 8, 16, 32, or 64 | Retrigger the same pitch. Over limit, fade the quietest, with released voices first. |
| 17 | Mosaic | 16, 32, 64, or 128, with extra fade slots | Prefer released, then sustained, then held. Within each group choose the quietest, then oldest within the peak tie window. |
| 18 | Twin | 4–12 shared across parts | Within a part's allocation, idle, then oldest releasing, then oldest held with fade. |

The table comes from the pinned instrument sources and the corresponding Rust
implementations. The probe tests the limits and settings in `voice_steal.py`. It
sends distinct pitches up to the chosen limit and adds three pitches, one per
128-frame block. Each snapshot settles for eight blocks to allow steal fades.
Mosaic publishes sounding voice pitches directly in scope slots 128–135. For
the other pitched instruments, a note-off for each candidate is rendered from
the same initial sequence. A surviving pitch makes a detectable change against
the identical repeat control. Identical PCM means no response, and a nonzero
change at or below the existing tolerance of `1e-6` fails as ambiguous. Bass and
Operator do not expose a voice count through the ABI.

Pendulum sends a full held chord and compares PCM across the point where its
ball-generated notes saturate the pool. Pitch-by-pitch releases would change the
generator's chord rather than identify existing voices. Rhythm uses direct
playheads to prove that an unmapped ninth event does nothing and a ninth hit on
a mapped pad restarts only that pad. Mosaic also checks distinct normalized
velocities that both round to MIDI byte 91.

The probe covers the configured patches and event sequences. It does not cover
every preset, voice mode, or timing of simultaneous events.
