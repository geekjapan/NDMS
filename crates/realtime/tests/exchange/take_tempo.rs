// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_realtime::SessionEventKind;

const BLOCK: usize = 128;

/// A steady tone whose level never returns to zero, so a dropped or repeated frame shows.
fn tone(bpm: u32) -> Renderer {
    Renderer::prepare(&song(bpm), RATE).unwrap()
}

fn song(bpm: u32) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "transport": { "bpm": bpm },
            "session": { "launchQuant": 0.01 },
            "tracks": [{
                "type": 1,
                "instrument": { "kind": 0 },
                "midiClips": [{ "startBeat": 0, "lengthBeats": 64, "notes": [
                    { "pitch": 48, "start": 0, "length": 64 }
                ]}],
                "sessionSlots": [
                    { "scene": 0, "lengthBeats": 4, "notes": [{ "pitch": 60, "length": 4 }] }
                ]
            }]
        }))
        .unwrap()
}

fn beats(frames: usize, bpm: u32) -> f64 {
    frames as f64 * f64::from(bpm) / (60. * f64::from(RATE))
}

#[test]
fn a_tempo_change_inside_a_take_keeps_every_recorded_frame_and_the_sample() {
    for (from, to, mapped) in [
        (120, 150, false),
        (150, 60, false),
        (90, 91, false),
        (120, 150, true),
        (150, 60, true),
        (90, 91, true),
    ] {
        let (mut control, mut audio) = connect(tone(from), FIRST);
        let mut block = [[0.; 2]; BLOCK];
        control.seek(96_000);
        control.play();
        audio.process(&mut block);
        let take = control
            .arm_rolling_take(
                FIRST,
                Some((NodeId::Master, 1 << 16)),
                None,
                Box::new(|frame| frame.is_some()),
                true,
            )
            .unwrap();
        let (mut bus, pass) = (take.bus.unwrap(), take.session.unwrap());
        let mut played = Vec::new();
        let mut run = |audio: &mut ndms_realtime::AudioEndpoint, count: usize| {
            for _ in 0..count {
                assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
                played.extend_from_slice(&block);
            }
        };
        run(&mut audio, 5);
        let start = control.poll_session_event().unwrap();
        let SessionEventKind::PassStarted { request, clock } = start.kind else {
            panic!("{start:?}");
        };
        assert_eq!(request, pass.id());
        let before = control.snapshot();

        let map = mapped.then(|| GraphMap::in_place(&song(from), &song(to)));
        control
            .publish_take_tempo(revision(1), tone(to), map)
            .unwrap();
        // The recorder keeps reading while the callback still renders the old graph.
        assert_eq!(bus.fault(), None);
        run(&mut audio, 7);
        let after = control.snapshot();
        assert_eq!(after.stamp, revision(1));
        assert_eq!(after.session_bpm, f64::from(to));
        // The playhead keeps its sample, so its beat moves: reference Transport.h 47-59.
        let landed = beats(before.position as usize, to);
        let expected = landed + beats(7 * BLOCK, to);
        eprintln!(
            "{from}->{to}: beat {} expected {expected}, position {} -> {}, bus {} of {}",
            after.session_beat,
            before.position,
            after.position,
            bus.available_frames(),
            12 * BLOCK
        );
        assert!((after.session_beat - expected).abs() < 1e-9);
        assert_eq!(after.position, before.position + 7 * BLOCK as u64);
        // The take clock counts rendered frames whatever tempo they were played at.
        assert_eq!(
            after.session_recording_position,
            Some((pass.id(), clock.frame + 12 * BLOCK as u64))
        );

        let changed = control.poll_session_event().unwrap();
        assert_eq!(
            (changed.stamp, changed.sequence),
            (FIRST, start.sequence + 1)
        );
        let SessionEventKind::TakeTempo { next, frame, clock } = changed.kind else {
            panic!("{changed:?}");
        };
        assert_eq!((next, frame), (revision(1), before.position));
        assert_eq!(clock.bpm(), f64::from(to));
        assert!((clock.beat() - landed).abs() < 1e-9);
        assert_eq!(clock.frame, before.position);

        assert_eq!(bus.fault(), None);
        let mut recorded = vec![[0.; 2]; 13 * BLOCK];
        assert_eq!(bus.read(&mut recorded), 12 * BLOCK);
        assert_eq!(bus.dropped_frames(), 0);
        assert!(played.iter().all(|frame| *frame != [0.; 2]));
        assert_eq!(recorded[..12 * BLOCK], played);
        assert_eq!(control.poll_session_event(), None);

        // Any other edit still ends the take on its last frame.
        control.publish(revision(2), tone(to)).unwrap();
        audio.process(&mut block);
        assert_eq!(bus.fault(), Some(BusCaptureFault::GraphChanged));
        assert!(matches!(
            control.poll_session_event().unwrap().kind,
            SessionEventKind::GraphReplaced { next, .. } if next == revision(2)
        ));
        assert_eq!(control.snapshot().session_recording_position, None);
    }
}
