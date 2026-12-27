// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, time::Instant};

use ndms_midi::{MidiEventKind, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

pub fn measure(path: &Path) {
    const BLOCKS: usize = 2048;
    const NOTES: usize = 512;
    let document = ProjectDocument::open(&path.join("assignment.nota")).unwrap();
    let tempo = TempoMap::from_manifest(document.manifest()).unwrap();
    let timeline = MidiTimeline::prepare(&document, &tempo, 48_000).unwrap();
    let mut player = timeline.new_player();
    let mut events = Vec::with_capacity(NOTES * 2 + 16);
    let mut timings = [0; BLOCKS];
    for draw in 0..=BLOCKS {
        player.sync_session_only(0);
        assert_eq!(player.queue_slot(&timeline, 0, 0).unwrap(), 0);
        events.clear();
        let before = Instant::now();
        player
            .process(&timeline, 128, |event| events.push(event))
            .unwrap();
        let elapsed = before.elapsed().as_nanos();

        let mut on = [[false; 8]; 64];
        let mut off = [[false; 8]; 64];
        let mut ids = [[0; 8]; 64];
        let mut verified = 0;
        for event in &events {
            let (offset, pitch, note_id, bank) = match event.kind {
                MidiEventKind::NoteOn {
                    pitch,
                    velocity,
                    note_id,
                } if velocity == ndms_midi::normalized_velocity(91) => {
                    (event.frame_offset - 1, pitch, note_id, &mut on)
                }
                MidiEventKind::NoteOff { pitch, note_id, .. } => {
                    (event.frame_offset - 64, pitch, note_id, &mut off)
                }
                MidiEventKind::AllNotesOff
                | MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                } if event.frame_offset == 0 => continue,
                _ => panic!("unexpected assignment event {event:?}"),
            };
            assert_eq!(event.track, 0);
            let note = usize::from(pitch - 48);
            let frame = offset as usize;
            assert_eq!(frame % 8, note / 8);
            let column = note % 8;
            assert!(!std::mem::replace(&mut bank[frame][column], true));
            if matches!(event.kind, MidiEventKind::NoteOn { .. }) {
                ids[frame][column] = note_id;
            } else {
                assert_eq!(ids[frame][column], note_id);
            }
            verified += 1;
        }
        assert_eq!(verified, NOTES * 2);
        if draw > 0 {
            timings[draw - 1] = elapsed;
        }
    }
    timings.sort_unstable();
    println!(
        "{{\"blocks\":{BLOCKS},\"events_per_block\":{},\"process_p99_ns\":{},\"process_max_ns\":{}}}",
        NOTES * 2,
        timings[(BLOCKS * 99).div_ceil(100) - 1],
        timings[BLOCKS - 1]
    );
}
