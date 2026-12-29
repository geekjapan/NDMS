// SPDX-License-Identifier: AGPL-3.0-only

//! Where the playhead stands after a tempo change. The expected values come from the reference
//! `Transport.h` 47-67 and 131-138 and `Transport.cpp` 32-46, run with the same inputs.

use super::*;
use ndms_realtime::{AudioEndpoint, Control};

const HALF_BEAT: usize = 12_000;

struct Song {
    bpm: u32,
    held: bool,
    looped: Option<(u32, u32)>,
    quantum: f64,
}

fn at(bpm: u32) -> Song {
    Song {
        bpm,
        held: false,
        looped: None,
        quantum: 0.01,
    }
}

/// Every song here has the same tracks.
fn map() -> GraphMap {
    GraphMap::in_place(&at(120).document(), &at(120).document())
}

impl Song {
    fn document(&self) -> ProjectDocument {
        let (on, start, end) = self
            .looped
            .map_or((false, 0, 0), |(start, end)| (true, start, end));
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "sceneCount": 2,
                "transport": {
                    "bpm": self.bpm, "loopOn": on, "loopStart": start, "loopEnd": end
                },
                "session": {
                    "launchQuant": self.quantum, "scenes": [{ "index": 1, "tempo": 90 }]
                },
                "tracks": [{
                    "type": 1,
                    "instrument": { "kind": 0 },
                    "sessionSlots": [
                        { "scene": 0, "lengthBeats": 4, "loop": true,
                          "notes": [{ "pitch": 60, "length": 4 }] },
                        { "scene": 1, "lengthBeats": 4, "loop": true,
                          "notes": [{ "pitch": 64, "length": 4 }] }
                    ]
                }]
            }))
            .unwrap()
    }

    fn renderer(&self) -> Renderer {
        let mut renderer = Renderer::prepare(&self.document(), RATE).unwrap();
        renderer.hold_tempo(self.held);
        renderer
    }
}

fn roll(audio: &mut AudioEndpoint, frames: usize) {
    let mut block = [[0.; 2]; 480];
    for chunk in (0..frames).step_by(block.len()) {
        let block = &mut block[..480.min(frames - chunk)];
        assert_eq!(memory_operations(|| audio.process(block)), (0, 0));
    }
}

fn playhead(control: &Control) -> (u64, f64) {
    let snapshot = control.snapshot();
    assert!(!snapshot.render_faulted && !snapshot.faulted);
    (snapshot.position, snapshot.session_beat)
}

#[track_caller]
fn assert_playhead(control: &Control, position: u64, beat: f64) {
    let actual = playhead(control);
    assert_eq!(actual.0, position, "beat {}", actual.1);
    assert!((actual.1 - beat).abs() < 1e-9, "{} != {beat}", actual.1);
}

type Publish = fn(&mut Control, GraphStamp, Renderer) -> Result<(), PublishError>;

const PATHS: [(&str, Publish); 6] = [
    ("tempo", Control::publish_tempo),
    ("slots", |control, stamp, next| {
        control.publish_listener_tempo(stamp, next, None)
    }),
    ("take", |control, stamp, next| {
        control.publish_take_tempo(stamp, next, None)
    }),
    ("mapped edit", |control, stamp, next| {
        control.publish_edit(stamp, next, map())
    }),
    ("mapped slots", |control, stamp, next| {
        control.publish_listener_tempo(stamp, next, Some(map()))
    }),
    ("mapped take", |control, stamp, next| {
        control.publish_take_tempo(stamp, next, Some(map()))
    }),
];

#[test]
fn a_flat_tempo_change_keeps_the_sample_and_moves_the_beat() {
    for (name, publish) in PATHS {
        let (mut control, mut audio) = connect(at(120).renderer(), FIRST);
        control.seek_beat(32.0);
        control.play();
        roll(&mut audio, 480);
        assert_playhead(&control, 768_480, 32.02);
        publish(&mut control, revision(1), at(150).renderer()).unwrap();
        audio.process(&mut []);
        eprintln!("{name}: {:?}", playhead(&control));
        assert_playhead(&control, 768_480, 40.025);
        roll(&mut audio, 480);
        assert_playhead(&control, 768_960, 40.05);
        assert!(control.snapshot().playing);
    }
}

#[test]
fn taking_moving_and_releasing_a_held_tempo_keeps_the_beat() {
    let held = |bpm| Song {
        held: true,
        ..at(bpm)
    };
    for (name, publish) in PATHS {
        let (mut control, mut audio) = connect(at(120).renderer(), FIRST);
        control.seek_beat(32.0);
        control.play();
        roll(&mut audio, 480);
        for (index, (song, position)) in [
            (held(150), 614_784),
            (held(75), 1_229_568),
            (at(120), 768_480),
        ]
        .into_iter()
        .enumerate()
        {
            publish(&mut control, revision(index as u64 + 1), song.renderer()).unwrap();
            audio.process(&mut []);
            eprintln!("{name}: {:?}", playhead(&control));
            assert_playhead(&control, position, 32.02);
        }
    }
}

#[test]
fn a_loop_takes_a_playhead_that_a_tempo_change_moved_past_its_end() {
    let looped = |bpm| Song {
        looped: Some((4, 8)),
        ..at(bpm)
    };
    for (name, publish) in PATHS {
        // Beat 6 of a loop over beats 4 to 8 lands on beat 7.5, still inside.
        let (mut control, mut audio) = connect(looped(120).renderer(), FIRST);
        control.seek_beat(6.0);
        control.play();
        audio.process(&mut []);
        publish(&mut control, revision(1), looped(150).renderer()).unwrap();
        audio.process(&mut []);
        assert_playhead(&control, 144_000, 7.5);
        roll(&mut audio, 9_600);
        assert_playhead(&control, 76_800, 4.0);

        // At 300 BPM the loop ends at frame 76,800, so the playhead wraps at once.
        roll(&mut audio, 4_800);
        publish(&mut control, revision(2), looped(300).renderer()).unwrap();
        audio.process(&mut []);
        eprintln!("{name}: {:?}", playhead(&control));
        assert_playhead(&control, 38_400, 4.0);
        roll(&mut audio, 480);
        assert_playhead(&control, 38_880, 4.05);
    }
}

#[test]
fn a_playhead_past_the_loop_plays_on_until_a_tempo_change_puts_it_back_inside() {
    let looped = |bpm| Song {
        looped: Some((4, 8)),
        ..at(bpm)
    };
    for (_, publish) in PATHS {
        let (mut control, mut audio) = connect(looped(120).renderer(), FIRST);
        control.seek_beat(9.0);
        control.play();
        audio.process(&mut []);
        publish(&mut control, revision(1), looped(150).renderer()).unwrap();
        roll(&mut audio, 4_800);
        assert_playhead(&control, 220_800, 11.5);
        // Frame 220,800 is beat 4.6 at 60 BPM. The loop ends at frame 384,000.
        publish(&mut control, revision(2), looped(60).renderer()).unwrap();
        audio.process(&mut []);
        assert_playhead(&control, 220_800, 4.6);
        roll(&mut audio, 163_200 + 480);
        assert_playhead(&control, 192_480, 4.01);
    }
}

#[test]
fn a_stopped_playhead_keeps_its_sample_past_a_shorter_loop() {
    let looped = |bpm| Song {
        looped: Some((4, 8)),
        ..at(bpm)
    };
    let (mut control, mut audio) = connect(looped(120).renderer(), FIRST);
    control.seek_beat(6.0);
    audio.process(&mut []);
    control
        .publish_tempo(revision(1), looped(300).renderer())
        .unwrap();
    audio.process(&mut []);
    assert_playhead(&control, 144_000, 15.0);
}

#[test]
fn a_playing_slot_keeps_its_own_beats_while_the_playhead_beat_moves() {
    for mapped in [false, true] {
        let (mut control, mut audio) = connect(at(120).renderer(), FIRST);
        control.play();
        control.queue_slot(FIRST, 0, 0).unwrap();
        roll(&mut audio, 3 * HALF_BEAT);
        assert_playhead(&control, 36_000, 1.5);
        let mut slot = 1.5;
        let mut stamp = FIRST;
        for (index, (bpm, beat)) in [(150, 1.875), (60, 0.75), (120, 1.5)]
            .into_iter()
            .enumerate()
        {
            stamp = revision(index as u64 + 1);
            control
                .publish_listener_tempo(stamp, at(bpm).renderer(), mapped.then(map))
                .unwrap();
            audio.process(&mut []);
            while control.poll_session_receipt().is_some() {}
            assert_playhead(&control, 36_000, beat);
            let read = control.read_slot(stamp, 0).unwrap();
            audio.process(&mut []);
            let receipt = control.poll_session_receipt().unwrap();
            assert_eq!(receipt.id, read);
            assert_eq!(
                receipt.outcome,
                SessionOutcome::SlotState {
                    track: 0,
                    pending: None,
                    active: Some(0),
                    position_millibeats: Some((slot * 1000.0_f64).round() as u64),
                    frame: 36_000,
                }
            );
        }
        // The slot goes on at the new speed.
        roll(&mut audio, HALF_BEAT);
        slot += 0.5;
        control.read_slot(stamp, 0).unwrap();
        audio.process(&mut []);
        assert!(matches!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::SlotState { position_millibeats: Some(millibeats), .. }
                if millibeats == (slot * 1000.0_f64).round() as u64
        ));
    }
}

#[test]
fn a_waiting_launch_takes_the_next_boundary_after_the_tempo_changed() {
    for mapped in [false, true] {
        let bars = |bpm| Song {
            quantum: 4.0,
            ..at(bpm)
        };
        let (mut control, mut audio) = connect(bars(120).renderer(), FIRST);
        control.play();
        roll(&mut audio, HALF_BEAT);
        control.queue_slot(FIRST, 0, 0).unwrap();
        roll(&mut audio, 60_000);
        assert_playhead(&control, 72_000, 3.0);
        // Beat 3 becomes 3.75, so beat 4 is 4,800 frames away.
        control
            .publish_listener_tempo(revision(1), bars(150).renderer(), mapped.then(map))
            .unwrap();
        roll(&mut audio, 4_800);
        assert!(!control.snapshot().session_slots_active || control.snapshot().peak == [0.; 2]);
        roll(&mut audio, 4_800);
        assert!(control.snapshot().session_slots_active);
        while control.poll_session_receipt().is_some() {}
        control.read_slot(revision(1), 0).unwrap();
        audio.process(&mut []);
        assert_eq!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::SlotState {
                track: 0,
                pending: None,
                active: Some(0),
                position_millibeats: Some(250),
                frame: 81_600,
            }
        );
    }
}

#[test]
fn a_project_tempo_replaces_the_tempo_a_scene_set() {
    for mapped in [false, true] {
        let (mut control, mut audio) = connect(at(120).renderer(), FIRST);
        control.play();
        control.queue_scene(FIRST, 1).unwrap();
        roll(&mut audio, HALF_BEAT);
        assert_eq!(control.snapshot().session_bpm, 90.0);
        control
            .publish_listener_tempo(revision(1), at(150).renderer(), mapped.then(map))
            .unwrap();
        roll(&mut audio, 480);
        assert_eq!(control.snapshot().session_bpm, 150.0);
        assert_playhead(&control, 12_480, 12_480.0 / 19_200.0);
        assert!(control.snapshot().session_slots_active);
    }
}
