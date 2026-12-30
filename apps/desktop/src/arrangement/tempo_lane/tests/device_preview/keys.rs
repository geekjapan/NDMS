// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
use ndms_racks::{Chain, Child, RackKind, RackState};

#[derive(Debug)]
struct Sound {
    level: f32,
    crossings: usize,
    inverted: bool,
}

impl Player {
    fn stopped(session: &ProjectSession, beat: f64) -> Self {
        let mut player = Self::new(session, beat);
        player.control.stop_at_beat(beat);
        player.audio.process(&mut [[0.; 2]; 256]);
        player
    }

    fn key(&mut self, note_id: u64, down: bool) {
        let kind = if down {
            LiveMidiKind::NoteOn {
                note_id,
                pitch: 60,
                velocity: 1.,
            }
        } else {
            LiveMidiKind::NoteOff {
                note_id,
                pitch: 60,
                velocity: 0,
            }
        };
        let event = LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        });
        let stamp = self.control.snapshot().stamp;
        self.control.enqueue_live_midi(stamp, &[event]).unwrap();
    }

    /// Strike middle C for a tenth of a second, then let it ring out.
    fn strike(&mut self) -> Sound {
        static NOTE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NOTE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.key(id, true);
        let mut pcm = [[0.; 2]; 4_800];
        for block in pcm.chunks_mut(128) {
            self.audio.process(block);
        }
        self.key(id, false);
        for _ in 0..200 {
            self.audio.process(&mut [[0.; 2]; 128]);
        }
        let right = pcm.map(|[_, right]| right);
        Sound {
            level: right.iter().fold(0., |peak, sample| peak.max(sample.abs())),
            crossings: right
                .windows(2)
                .filter(|pair| (pair[0] < 0.) != (pair[1] < 0.))
                .count(),
            inverted: pcm.iter().map(|[left, right]| left * right).sum::<f32>() < 0.,
        }
    }
}

fn keys(manifest: impl FnOnce(&mut Value)) -> Value {
    let mut track = json!({"type":1,"name":"Keys","instrument":{"kind":0}});
    manifest(&mut track);
    let mut document = ProjectDocument::new().manifest().clone();
    document["tracks"] = json!([track]);
    document
}

fn rack(kind: RackKind) -> ProjectDocument {
    let mut rack = RackState::empty(kind);
    rack.thru = false;
    let mut chain = Chain {
        midi: vec![Child {
            kind: 2,
            params: vec![0., 0., 0.],
            ..Child::default()
        }],
        ..Chain::default()
    };
    if kind == RackKind::Instrument {
        chain.instrument.kind = 0;
    }
    rack.chains.push(chain);
    let (project, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let midi = kind == RackKind::Midi;
    let manifest = keys(|track| {
        if midi {
            track["midiEffects"] = json!([{"kind":6,"state":state}]);
        } else {
            track["instrument"] = json!({"kind":3,"state":state});
        }
        track["automation"] = json!([{"target":4,"deviceIndex":if midi { -1000 } else { -1 },
            "chain":0,"slot":-1000,"paramIndex":2,"points":[
                {"beat":4.,"value":0.},{"beat":8.,"value":0.}]}]);
    });
    project.with_manifest(manifest).unwrap()
}

type Changed = fn(&Sound, &Sound) -> bool;

/// Each case drags the first point of a flat curve while the playhead waits after it.
fn cases() -> Vec<(&'static str, ProjectDocument, f32, Changed)> {
    let flat = |target: Value, value: f64| {
        let mut lane = target;
        lane["points"] = json!([{"beat":4.,"value":value},{"beat":8.,"value":value}]);
        json!([lane])
    };
    let plain = |manifest: Value| ProjectDocument::new().with_manifest(manifest).unwrap();
    let transposed: Changed = |now, before| now.crossings * 2 > before.crossings * 3;
    vec![
        (
            "Keys automation · Invert L",
            plain(keys(|track| {
                track["devices"] = json!([utility()]);
                track["automation"] = flat(json!({"target":2,"deviceIndex":0,"paramIndex":7}), 0.);
            })),
            0.,
            |now, before| now.inverted && !before.inverted,
        ),
        (
            "Keys automation · Volume",
            plain(keys(|track| {
                track["automation"] = flat(json!({"target":0}), 0.);
            })),
            0.,
            |now, before| now.level > 0.01 && before.level == 0.,
        ),
        (
            "Keys automation · Transpose",
            plain(keys(|track| {
                track["midiEffects"] = json!([{"kind":2,"params":[0,0,0]}]);
                track["automation"] = flat(json!({"target":4,"deviceIndex":0,"paramIndex":2}), 0.);
            })),
            0.5,
            transposed,
        ),
        (
            "Keys automation · Transpose",
            rack(RackKind::Midi),
            0.5,
            transposed,
        ),
        (
            "Keys automation · Transpose",
            rack(RackKind::Instrument),
            0.5,
            transposed,
        ),
    ]
}

#[test]
fn f0993_live_keys_follow_a_dragged_lane_whether_stopped_or_rolling() {
    for (index, (lane, project, from, changed)) in cases().into_iter().enumerate() {
        for rolling in [false, true] {
            let context = format!("case {index} {lane}, rolling {rolling}");
            let (mut ui, canvas) = open(project.clone(), lane);
            let original = ui.session().document().manifest().clone();
            let mut player = if rolling {
                Player::new(ui.session(), 5.)
            } else {
                Player::stopped(ui.session(), 5.)
            };
            let parked = player.control.snapshot().position;
            let before = player.strike();
            for cancel in [true, false] {
                let start = at(canvas, 4., from);
                let end = at(canvas, 4., 1.);
                press(&mut ui, start, Modifiers::NONE);
                ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    if rolling {
                        player.control.seek_beat(5.);
                    }
                    assert!(player.update(&ui), "{context} asked for no preview");
                    let now = player.strike();
                    if changed(&now, &before) {
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "{context} stayed at {now:?}, before {before:?}"
                    );
                }
                if !rolling {
                    assert_eq!(player.control.snapshot().position, parked);
                }
                assert_eq!(ui.session().document().manifest(), &original);
                if cancel {
                    ui.frame(
                        vec![key(egui::Key::Escape, Modifiers::NONE)],
                        Modifiers::NONE,
                    );
                    assert!(!player.update(&ui));
                    if rolling {
                        player.control.seek_beat(5.);
                    }
                    let restored = player.strike();
                    assert!(!changed(&restored, &before), "{context} {restored:?}");
                }
                release(&mut ui, end, Modifiers::NONE);
                assert_eq!(ui.session().can_undo(), !cancel, "{context}");
            }
            let mut after = if rolling {
                Player::new(ui.session(), 5.)
            } else {
                Player::stopped(ui.session(), 5.)
            };
            assert!(changed(&after.strike(), &before), "{context} after commit");
            ui.app.dispatch(Action::Undo, &ui.ctx);
            assert_eq!(ui.session().document().manifest(), &original);
        }
    }
}

/// Nota adds the changed lane value to the wire of a rolling track and leaves its notes alone,
/// from the Arrangement, a Session slot or the keys (`RenderMidiAndSynth.cpp:711-722`).
#[test]
fn f0996_a_wheel_lane_drag_bends_held_notes_from_the_arrangement_session_and_keys() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Notes {
        Arrangement,
        Session,
        Keys,
    }
    fn pitch(player: &mut Player, notes: Notes) -> usize {
        let mut pcm = [[0.; 2]; 4_800];
        for block in pcm.chunks_mut(128) {
            player.audio.process(block);
        }
        let level = pcm
            .iter()
            .fold(0., |peak: f32, frame| peak.max(frame[0].abs()));
        assert!(level > 0.01, "{notes:?} fell to {level}");
        pcm.windows(2)
            .filter(|pair| (pair[0][0] < 0.) != (pair[1][0] < 0.))
            .count()
    }
    for notes in [Notes::Arrangement, Notes::Session, Notes::Keys] {
        let clip = json!([{"pitch":84,"start":0,"length":400,"velocity":0.8}]);
        let mut manifest = keys(|track| {
            track["automation"] =
                json!([{"target":7,"paramIndex":128,"points":[{"beat":4.,"value":0.}]}]);
            match notes {
                Notes::Arrangement => {
                    track["midiClips"] = json!([{"startBeat":5,"lengthBeats":400,"notes":clip}]);
                }
                Notes::Session => {
                    track["sessionSlots"] = json!([{"scene":0,"lengthBeats":400,"notes":clip}]);
                }
                Notes::Keys => {}
            }
        });
        manifest["session"]["launchQuant"] = json!(0.01);
        let (_dir, mut ui, canvas) = show(manifest, "Keys automation · Pitch wheel");
        let original = ui.session().document().manifest().clone();
        let mut player = Player::new(ui.session(), 5.);
        match notes {
            Notes::Arrangement => {}
            Notes::Session => {
                let stamp = player.control.snapshot().stamp;
                player.control.queue_slot(stamp, 0, 0).unwrap();
            }
            Notes::Keys => player.key(1, true),
        }
        for _ in 0..40 {
            player.audio.process(&mut [[0.; 2]; 128]);
        }
        let before = pitch(&mut player, notes);
        for cancel in [true, false] {
            press(&mut ui, at(canvas, 4., 0.5), Modifiers::NONE);
            ui.frame(
                vec![Event::PointerMoved(at(canvas, 4., 1.))],
                Modifiers::NONE,
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                assert!(player.update(&ui), "{notes:?} asked for no preview");
                let now = pitch(&mut player, notes);
                if now * 100 > before * 109 {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{notes:?} stayed at {now}, before {before}"
                );
            }
            assert_eq!(
                player.control.snapshot().session_slots_active,
                notes == Notes::Session
            );
            assert_eq!(ui.session().document().manifest(), &original);
            if cancel {
                ui.frame(
                    vec![key(egui::Key::Escape, Modifiers::NONE)],
                    Modifiers::NONE,
                );
                assert!(!player.update(&ui));
                player.audio.process(&mut [[0.; 2]; 128]);
                assert!(pitch(&mut player, notes).abs_diff(before) <= 1, "{notes:?}");
            }
            release(&mut ui, at(canvas, 4., 1.), Modifiers::NONE);
            assert_eq!(ui.session().can_undo(), !cancel, "{notes:?}");
        }
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.session().document().manifest(), &original);
    }
}
