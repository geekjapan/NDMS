# Imported clips and range consolidation ABI probes

Each probe generates a stereo 48 kHz WAV with one impulse. The C probe uses the pinned public header and the C# probe uses the supplied unchanged Nota.Engine assembly.

The import test rejects an incomplete job, moves the original WAV before placing the completed import, then deletes it after closing the job. Two placements from that job reuse one sample. A separate engine verifies playback of a clip that starts before beat zero. Playback and an undo/redo cycle verify that the clips retain the decoded audio.

The consolidation test checks a mixed selection with MIDI notes, a velocity envelope, a sustain controller and two audio clips with unequal gains separated by silence. It covers empty selections, surviving MIDI outside the range, the new clip locations, the rendered signal, undo/redo, and a WAV export and reload through the clients. A separate neutral RePitch case verifies that the bounced clip retains warp and matches the full rendered buffer.

The Rust integration test `prepared_clip_uses_memory_when_backing_file_is_unavailable_and_saves_portably` exercises the real bundle writer. It temporarily moves the private staged WAV during clip placement and rendering, restores it for Save As, and reopens both imported and consolidated bundles after the original engine is dropped.
