// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;
use std::time::Instant;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_midi_effects::MidiChain;
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

pub fn measure(path: &Path) {
    const VOICES: usize = 16;
    const BLOCKS: usize = 2048;
    let project = ProjectDocument::open(path).expect("open P13 synthetic source");
    let tempo = TempoMap::from_manifest(project.manifest()).unwrap();
    let mut chain = MidiChain::prepare(&project.manifest()["tracks"][0], 48_000, &tempo).unwrap();
    let mut timings = [0; BLOCKS];

    for block in 0..=BLOCKS {
        let input: [MidiEvent; VOICES] = std::array::from_fn(|voice| MidiEvent {
            frame_offset: voice as u32 + 1,
            track: 0,
            role: 0,
            channel: 0,
            kind: MidiEventKind::NoteOn {
                note_id: voice as u64 + 1,
                pitch: 48 + voice as u8,
                velocity: ndms_midi::normalized_velocity(1 + ((block + voice) % 127) as u8),
            },
        });
        let mut output = [input[0]; VOICES];
        let mut count = 0;
        let before = Instant::now();
        chain.process((block * 128) as u64, 128, &input, |event| {
            output[count] = event;
            count += 1;
        });
        let elapsed = before.elapsed().as_nanos();
        assert_eq!(count, VOICES);
        for (index, (&source, actual)) in input.iter().zip(output).enumerate() {
            let kind = MidiEventKind::NoteOn {
                note_id: index as u64 + 1,
                pitch: 48 + index as u8,
                velocity: ndms_midi::normalized_velocity(91),
            };
            assert_eq!(actual, MidiEvent { kind, ..source });
        }
        if block > 0 {
            timings[block - 1] = elapsed;
        }
    }
    timings.sort_unstable();
    println!(
        "{{\"blocks\":{BLOCKS},\"events\":{},\"velocity\":91,\"process_p99_ns\":{},\"process_max_ns\":{}}}",
        BLOCKS * VOICES,
        timings[(BLOCKS * 99).div_ceil(100) - 1],
        timings[BLOCKS - 1]
    );
}
