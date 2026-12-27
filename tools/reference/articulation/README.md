# Arrangement articulation parity

Run `tools/reference/articulation/run.sh /path/to/nota` from an NDMS checkout with
Rust 1.95.0 and a C++20 compiler. The Nota checkout must be at
`ea4778c2d0b1048340542d955fdaec28642636e7`. The script builds the pinned
scheduler and instrument delivery code in a temporary directory, checks its
output against `nota-ea4778c2.txt`, then checks the Rust renderer's output against
the same trace. It uses a simulated instrument on each side and runs offline.

The four scenarios use synthetic notes at 48 kHz and 120 BPM. They cover repeated
latching articulation suppression, a trigger that leads its note, an explicit
momentary keyswitch channel, a default articulation, a negative track offset
with chase at playback start, a one-note articulation edit, and two releases
that share a frame with a new keyswitch. Each row reports the absolute frame,
hexadecimal MIDI status including channel, and decimal data bytes. Row order
preserves the delivery order of simultaneous switches.

The C++ probe calls the original `scheduleArticulations` and `playEvents` with
the transport's start-of-playback chase flags. The Rust test renders the
equivalent project through a hosted MIDI sink and omits the synthetic pitched
notes from the trace. The comparison covers Arrangement articulation delivery
to an instrument. Session, application controls, hosted plug-in binaries, and
physical MIDI output are outside this probe.
