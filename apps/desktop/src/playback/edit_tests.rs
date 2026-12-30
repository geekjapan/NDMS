// SPDX-License-Identifier: AGPL-3.0-only

//! What keeps playing while the project is edited, from the action to the rendered blocks.

use eframe::egui::{Context, Event, Key, RawInput};
use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationTarget, Command, DeviceId, DeviceKind, ProjectSession, SessionScenePatch,
    SessionSlotPatch, TrackId, TrackKind,
};
use serde_json::{Value, json};

use super::{Playback, SlotState, stamp};
use crate::arrangement::TrackEdit;
use crate::midi_inputs::Subscription;
use crate::studio::StudioPlayback;
use crate::{Action, Desktop};

/// Blocks before and after the edit. A block is 512 frames at 48 kHz.
const BEFORE: usize = 40;
const AFTER: usize = 60;

struct Run {
    app: Desktop,
    ctx: Context,
    clock: ndms_io::StepClock,
    audio: Vec<f32>,
}

impl Run {
    fn new(manifest: Value) -> Self {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.replace(
            ProjectDocument::new().with_manifest(manifest).unwrap(),
            &ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        let clock = app.playback.connect_stepped_test_clock(session);
        app.playback.play_recording_test_clock();
        let mut run = Self {
            app,
            ctx,
            clock,
            audio: vec![],
        };
        run.tick();
        run
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn playback(&self) -> &Playback {
        &self.app.playback
    }

    fn track(&self, index: usize) -> TrackId {
        self.session().track_id(index).unwrap()
    }

    fn device(&self, track: usize, index: usize) -> DeviceId {
        let session = self.session();
        (session.device_id_at_track_index(track, DeviceKind::Audio, index)).unwrap()
    }

    fn tick(&mut self) {
        let session = &mut self.app.workspace.as_mut().unwrap().session;
        let tempo = session.playback_tempo().unwrap();
        self.app
            .playback
            .tick(&self.ctx, session, &tempo, 64.0, Default::default(), |_| {});
        assert_eq!(self.app.playback.error, None);
    }

    fn play(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.clock.step();
            self.audio.extend_from_slice(self.clock.samples());
            self.tick();
        }
    }

    /// Apply the action and publish its graph. The callback takes it over in the next block.
    fn edit(&mut self, action: Action) {
        let before = self.session().stamp();
        self.app.dispatch(action, &self.ctx);
        assert_ne!(self.session().stamp(), before, "the edit was refused");
        self.app.playback.wait_for_prepared_graph();
        self.tick();
        assert!(self.playback().pending.is_none());
        assert_eq!(
            self.playback().graph_target,
            Some(stamp(self.session())),
            "the edit was not published"
        );
    }

    fn slots(&self) -> Vec<(usize, Option<usize>)> {
        (self.playback().slots.iter())
            .map(|(&track, slot): (_, &SlotState)| (track, slot.active))
            .filter(|(_, active)| active.is_some())
            .collect()
    }
}

fn peak(audio: &[f32]) -> f32 {
    audio
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

/// A silent track, then a held note through an Arpeggiator, a compressor and a delay.
fn song() -> Value {
    json!({
        "formatVersion": 39, "sceneCount": 3,
        "transport": {"bpm": 120}, "session": {"launchQuant": 0},
        "tracks": [
            {"type": 1, "instrument": {"kind": 0}, "volume": 1.0,
                "devices": [{"builtinKind": 3}, {"builtinKind": 0}],
                "midiClips": [{"startBeat": 32, "lengthBeats": 4, "notes": []}]},
            {"type": 1, "instrument": {"kind": 0}, "volume": 1.0,
                "midiEffects": [{"kind": 0}],
                "devices": [{"builtinKind": 1, "params": [-50.0, 8.0]}, {"builtinKind": 3}],
                "midiClips": [{"startBeat": 0, "lengthBeats": 32, "notes": [
                    {"pitch": 48, "start": 0, "length": 32, "velocity": 1.0},
                    {"pitch": 55, "start": 0, "length": 32, "velocity": 1.0}
                ]}],
                "sessionSlots": [
                    {"scene": 0, "lengthBeats": 8, "notes": []},
                    {"scene": 1, "lengthBeats": 8, "notes": [
                        {"pitch": 60, "start": 0, "length": 8, "velocity": 1.0}
                    ]}
                ]}
        ],
        "master": {"devices": [{"builtinKind": 3}]}
    })
}

#[test]
fn edits_elsewhere_leave_every_sample_of_a_playing_track_alone() {
    let mut plain = Run::new(song());
    plain.play(BEFORE + 3 * AFTER);
    assert!(peak(&plain.audio) > 1e-3);
    let command = |command| Action::Commands(vec![command]);
    type Edit = Box<dyn Fn(&Run) -> Action>;
    let edits: Vec<(&str, Edit)> = vec![
        (
            "add a track",
            Box::new(move |_| {
                command(Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "New".into(),
                })
            }),
        ),
        (
            "move a track",
            Box::new(move |run| {
                command(Command::MoveTrack {
                    track: run.track(0),
                    index: 1,
                })
            }),
        ),
        (
            "delete a track",
            Box::new(move |run| {
                command(Command::DeleteTrack {
                    track: run.track(0),
                })
            }),
        ),
        (
            "duplicate a track",
            Box::new(|run| {
                Action::TrackEdit(
                    run.session().stamp(),
                    TrackEdit::Duplicate,
                    vec![run.track(0)],
                )
            }),
        ),
        (
            "group a track",
            Box::new(move |run| {
                command(Command::GroupTracks {
                    tracks: vec![run.track(0)],
                })
            }),
        ),
        (
            "add an effect",
            Box::new(move |run| {
                command(Command::InsertDevice {
                    track: run.track(0),
                    kind: DeviceKind::Audio,
                    builtin_kind: 2,
                    index: 0,
                })
            }),
        ),
        (
            "remove an effect",
            Box::new(move |run| {
                command(Command::RemoveDevice {
                    device: run.device(0, 0),
                })
            }),
        ),
        (
            "reorder effects",
            Box::new(move |run| {
                command(Command::MoveDevice {
                    device: run.device(0, 0),
                    index: 1,
                })
            }),
        ),
        (
            "bypass an effect",
            Box::new(move |run| {
                command(Command::SetDeviceBypass {
                    device: run.device(0, 0),
                    bypassed: true,
                })
            }),
        ),
        (
            "fold the card of a playing effect",
            Box::new(move |run| {
                command(Command::SetDeviceFolded {
                    device: run.device(1, 1),
                    folded: true,
                })
            }),
        ),
        (
            "add a clip",
            Box::new(move |run| {
                command(Command::CreateMidiClip {
                    track: run.track(0),
                    start_beat: 40.0,
                    length_beats: 4.0,
                })
            }),
        ),
        (
            "add automation",
            Box::new(move |run| {
                command(Command::AddAutomationLane {
                    target: AutomationTarget::Volume {
                        track: run.track(0),
                    },
                })
            }),
        ),
        (
            "add a scene",
            Box::new(move |_| command(Command::InsertSessionScene { scene: 0 })),
        ),
    ];
    for (name, edit) in edits {
        let mut run = Run::new(song());
        run.play(BEFORE);
        let action = edit(&run);
        run.edit(action);
        run.play(AFTER);
        run.edit(Action::Undo);
        run.play(AFTER);
        run.edit(Action::Redo);
        run.play(AFTER);
        let differs = run.audio.iter().zip(&plain.audio).position(|(a, b)| a != b);
        assert_eq!(
            differs.map(|sample| sample / 1024),
            None,
            "{name}: first changed block"
        );
    }
}

#[test]
fn a_launched_slot_follows_its_track_and_its_scene() {
    let launch = |run: &mut Run| {
        run.play(1);
        let track = run.track(1);
        run.app.dispatch(
            Action::Studio(StudioPlayback::LaunchSlot { track, scene: 1 }),
            &run.ctx,
        );
        run.play(BEFORE);
        assert_eq!(run.slots(), [(1, Some(1))]);
    };
    let mut plain = Run::new(song());
    launch(&mut plain);
    plain.play(5 * AFTER);

    let mut run = Run::new(song());
    launch(&mut run);
    let first = run.track(0);
    let steps = [
        (Command::InsertSessionScene { scene: 0 }, (1, Some(2))),
        (Command::DeleteTrack { track: first }, (0, Some(2))),
        (
            Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "New".into(),
            },
            (0, Some(2)),
        ),
        (Command::DeleteSessionScene { scene: 0 }, (0, Some(1))),
        (Command::MoveSessionScene { from: 1, to: 0 }, (0, Some(0))),
    ];
    for (command, slot) in steps {
        let name = format!("{command:?}");
        run.edit(Action::Commands(vec![command]));
        assert_eq!(run.slots(), [slot], "{name}: before the callback reports");
        run.play(AFTER);
        assert_eq!(run.slots(), [slot], "{name}");
    }
    assert!(run.audio == plain.audio);
}

/// Nota edits the slot that plays, and its player reads the new settings
/// (session/EngineSessionSlots.cpp 277-292).
#[test]
fn edits_of_a_launched_slot_leave_its_notes_sounding() {
    let launched = || {
        let mut manifest = song();
        manifest["tracks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": 2, "returnIndex": 0, "volume": 0.0}));
        let mut run = Run::new(manifest);
        run.play(1);
        let track = run.track(1);
        run.app.dispatch(
            Action::Studio(StudioPlayback::LaunchSlot { track, scene: 1 }),
            &run.ctx,
        );
        run.play(BEFORE);
        assert_eq!(run.slots(), [(1, Some(1))]);
        run
    };
    let mut plain = launched();
    plain.play(3 * AFTER);
    type SlotActions = fn(TrackId) -> Vec<Action>;
    let edits: [(&str, SlotActions); 7] = [
        ("follow enabled", |_| {
            vec![
                Action::Commands(vec![Command::SetSessionFollowEnabled { enabled: false }]),
                Action::Undo,
                Action::Redo,
            ]
        }),
        ("scene follow", |_| {
            vec![
                Action::Commands(vec![Command::SetSessionScene {
                    scene: 1,
                    settings: SessionScenePatch {
                        follow_next_after_beats: Some(60.0),
                        ..Default::default()
                    },
                }]),
                Action::Undo,
                Action::Redo,
            ]
        }),
        ("slot follow", |track| {
            vec![
                Action::Commands(vec![Command::SetSessionSlot {
                    track,
                    scene: 1,
                    settings: SessionSlotPatch {
                        follow_a: Some(4),
                        follow_b: Some(9),
                        jump_scene: Some(2),
                        chance_a: Some(75),
                        chance_b: Some(25),
                        follow_beats: Some(60.0),
                        follow_bypass: Some(true),
                        ..Default::default()
                    },
                }]),
                Action::Undo,
                Action::Redo,
            ]
        }),
        ("slot loop", |track| {
            vec![
                Action::Commands(vec![Command::SetSessionSlot {
                    track,
                    scene: 1,
                    settings: SessionSlotPatch {
                        loop_enabled: Some(false),
                        ..Default::default()
                    },
                }]),
                Action::Undo,
                Action::Redo,
            ]
        }),
        ("slot length", |track| {
            vec![
                Action::Commands(vec![Command::SetSessionSlotLength {
                    track,
                    scene: 1,
                    length_beats: 12.0,
                }]),
                Action::Undo,
                Action::Redo,
            ]
        }),
        // LiveMix::manual: SetSend does not push onto undo history (TrackLifecycle.cpp).
        ("send level", |track| {
            vec![
                Action::Commands(vec![Command::SetSend {
                    track,
                    bus: 0,
                    value: 0.75,
                }]),
                Action::Commands(vec![Command::SetSend {
                    track,
                    bus: 0,
                    value: 0.0,
                }]),
                Action::Commands(vec![Command::SetSend {
                    track,
                    bus: 0,
                    value: 0.75,
                }]),
            ]
        }),
        ("send pre", |track| {
            vec![
                Action::Commands(vec![Command::SetSendPre {
                    track,
                    bus: 0,
                    value: true,
                }]),
                Action::Undo,
                Action::Redo,
            ]
        }),
    ];
    for (name, build) in edits {
        let mut run = launched();
        for action in build(run.track(1)) {
            run.edit(action);
            run.play(AFTER);
            assert_eq!(run.slots(), [(1, Some(1))], "{name}");
        }
        let differs = run.audio.iter().zip(&plain.audio).position(|(a, b)| a != b);
        assert_eq!(differs.map(|sample| sample / 1024), None, "{name}");
    }
}

#[test]
fn a_deleted_scene_or_track_leaves_no_playing_slot_behind() {
    for delete_track in [false, true] {
        let mut run = Run::new(song());
        run.play(1);
        let track = run.track(1);
        run.app.dispatch(
            Action::Studio(StudioPlayback::LaunchSlot { track, scene: 1 }),
            &run.ctx,
        );
        run.play(BEFORE);
        run.edit(Action::Commands(vec![if delete_track {
            Command::DeleteTrack { track }
        } else {
            Command::DeleteSessionScene { scene: 1 }
        }]));
        assert_eq!(run.slots(), []);
        run.play(AFTER);
        assert_eq!(run.slots(), []);
        let snapshot = run.playback().snapshot.unwrap();
        assert!(!run.playback().session_transport_active(&snapshot));
    }
}

#[test]
fn the_meters_of_a_moved_device_show_the_device_that_plays_on() {
    let reading = |run: &Run, track: usize| {
        let meters = run.playback().device_meters.as_ref().unwrap();
        let (_, observer) = (meters.effect(run.session(), run.track(track), 0)).unwrap();
        observer.gain_reduction_db()
    };
    let mut plain = Run::new(song());
    plain.play(BEFORE);
    let mut run = Run::new(song());
    run.play(BEFORE);
    let track = run.track(0);
    run.edit(Action::Commands(vec![Command::DeleteTrack { track }]));
    for _ in 0..4 {
        assert!(reading(&plain, 1) != 0.0);
        assert_eq!(reading(&run, 0), reading(&plain, 1));
        plain.play(1);
        run.play(1);
    }
}

#[test]
fn another_project_takes_nothing_over() {
    let mut run = Run::new(song());
    run.play(BEFORE);
    let old = run.playback().published.clone().unwrap();
    let document = run.session().document().clone();
    run.app.replace(document, &run.ctx);
    let next = super::GraphSource::new(run.session(), run.session().document().clone());
    assert!(next.after(&old).is_none());
}

/// A player at the keyboard of the computer, a gamepad or a MIDI keyboard.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hands {
    Computer,
    Gamepad,
    Midi,
}

const PORT: i32 = -35;

/// The armed track plays only what the hands hold.
struct Player {
    run: Run,
    hands: Hands,
    port: Subscription,
    held: [bool; 2],
}

impl Player {
    fn new(hands: Hands) -> Self {
        let mut song = song();
        song["tracks"][1]["midiClips"] = json!([]);
        song["tracks"][1]["midiEffects"] = json!([]);
        song["tracks"][1]["armed"] = json!(true);
        let mut run = Run::new(song);
        run.app.settings.current.synthetic_gamepads = true;
        run.app.settings.current.gamepad_enabled = hands == Hands::Gamepad;
        run.app
            .settings
            .current
            .set_performance_midi_input(PORT, hands == Hands::Midi);
        let mut player = Self {
            run,
            hands,
            port: Subscription::synthetic_for_test(),
            held: [false; 2],
        };
        player.play(2);
        player
    }

    /// One frame of the interface, then one block of the callback.
    fn play(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.frame(vec![]);
            self.run.play(1);
        }
    }

    fn frame(&mut self, events: Vec<Event>) {
        let app = &mut self.run.app;
        let ctx = &self.run.ctx;
        if self.hands == Hands::Gamepad {
            let sample = ndms_io::gamepad::Sample {
                token: 1,
                name: c"Synthetic pad",
                buttons: std::array::from_fn(|button| self.held.get(button) == Some(&true)),
                axes: [0.0; 6],
            };
            app.playback
                .sample_gamepads(&[sample], ndms_io::midi_host_time());
        }
        let input = RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.typing_input(ctx));
        let port = &self.port;
        app.poll_performance_midi(ctx, |_| Ok(port.musical_peer_for_test()));
        assert_eq!(app.playback.error, None);
    }

    fn midi(&mut self, bytes: [u8; 3]) {
        let [status, first, second] = bytes;
        let word = u32::from_be_bytes([0x20, status, first, second]);
        let packet = ndms_io::MidiEvent::new(ndms_io::midi_host_time(), &[word]).unwrap();
        self.port.queue_packet_for_test(packet);
    }

    fn hold(&mut self, key: usize, down: bool) {
        self.held[key] = down;
        let mut events = vec![];
        match self.hands {
            Hands::Computer => events.push(Event::Key {
                key: [Key::A, Key::D][key],
                physical_key: None,
                pressed: down,
                repeat: false,
                modifiers: Default::default(),
            }),
            Hands::Gamepad => {}
            Hands::Midi => self.midi([0x90, [60, 64][key], if down { 96 } else { 0 }]),
        }
        self.frame(events);
    }

    /// Hold a key through the edit, and press another one while its graph is prepared.
    fn play_through(mut self, edit: Option<&dyn Fn(&Run) -> Action>) -> Vec<f32> {
        self.hold(0, true);
        self.play(BEFORE);
        if let Some(edit) = edit {
            let action = edit(&self.run);
            self.run.app.dispatch(action, &self.run.ctx);
            assert!(self.run.playback().pending.is_some());
        }
        self.hold(1, true);
        self.run.app.playback.wait_for_prepared_graph();
        self.run.tick();
        self.play(AFTER);
        if self.hands == Hands::Midi {
            self.midi([0xb0, 64, 127]);
        }
        self.hold(1, false);
        self.play(AFTER);
        if edit.is_some() {
            self.run.edit(Action::Undo);
        }
        self.play(AFTER);
        if self.hands == Hands::Midi {
            self.midi([0xb0, 64, 0]);
        }
        self.hold(0, false);
        self.play(2 * AFTER);
        self.run.audio
    }
}

/// An edit never drops a key press (recording/EngineRecordingMidi.cpp 62-80).
#[test]
fn held_keys_outlast_edits_elsewhere_and_a_press_during_an_edit_sounds() {
    let first = |run: &Run| run.track(0);
    let one = |command| Action::Commands(vec![command]);
    type Edit<'a> = (&'a str, Box<dyn Fn(&Run) -> Action + 'a>);
    let edits: Vec<Edit> = vec![
        (
            "move the armed track",
            Box::new(|run| {
                one(Command::MoveTrack {
                    track: first(run),
                    index: 1,
                })
            }),
        ),
        (
            "delete the track above",
            Box::new(|run| one(Command::DeleteTrack { track: first(run) })),
        ),
        (
            "group the track above",
            Box::new(|run| {
                one(Command::GroupTracks {
                    tracks: vec![first(run)],
                })
            }),
        ),
        (
            "add an effect",
            Box::new(|run| {
                one(Command::InsertDevice {
                    track: first(run),
                    kind: DeviceKind::Audio,
                    builtin_kind: 2,
                    index: 0,
                })
            }),
        ),
        (
            "change a volume",
            Box::new(|run| {
                one(Command::SetVolume {
                    track: first(run),
                    value: 0.5,
                })
            }),
        ),
    ];
    for hands in [Hands::Computer, Hands::Gamepad, Hands::Midi] {
        let plain = Player::new(hands).play_through(None);
        let block = |n: usize| peak(&plain[n * 1024..(n + 1) * 1024]);
        assert!(block(BEFORE) > 1e-3, "{hands:?}: the held key is silent");
        for (name, edit) in &edits {
            let audio = Player::new(hands).play_through(Some(edit));
            let differs = audio.iter().zip(&plain).position(|(a, b)| a != b);
            assert_eq!(
                differs.map(|sample| sample / 1024),
                None,
                "{hands:?}, {name}: first changed block"
            );
        }
    }
}

/// Nota launches on the running tracks at once (session/EngineSession.cpp 187-228).
#[test]
fn a_clip_launched_around_an_edit_starts_where_its_scene_is_now() {
    let edits: [fn(&Run) -> Command; 3] = [
        |run| Command::DeleteTrack {
            track: run.track(0),
        },
        |_| Command::InsertSessionScene { scene: 0 },
        |run| Command::SetVolume {
            track: run.track(0),
            value: 0.5,
        },
    ];
    for edit in edits {
        for launched_first in [true, false] {
            let mut run = Run::new(song());
            run.play(BEFORE);
            let track = run.track(1);
            let command = edit(&run);
            let name = format!("{command:?}, launched first: {launched_first}");
            let launch = |scene| Action::Studio(StudioPlayback::LaunchSlot { track, scene });
            if launched_first {
                // The callback has not run since the launch when the edit is published.
                run.app.dispatch(launch(1), &run.ctx);
                run.app
                    .dispatch(Action::Commands(vec![command.clone()]), &run.ctx);
            } else {
                run.app
                    .dispatch(Action::Commands(vec![command.clone()]), &run.ctx);
                let moved = matches!(command, Command::InsertSessionScene { .. });
                run.app.dispatch(launch(1 + usize::from(moved)), &run.ctx);
            }
            assert!(run.playback().pending.is_some(), "{name}");
            run.app.playback.wait_for_prepared_graph();
            run.tick();
            run.play(8);
            let row = run.session().track_index(track).unwrap();
            let scene = match command {
                Command::InsertSessionScene { .. } => 2,
                _ => 1,
            };
            assert_eq!(run.slots(), [(row, Some(scene))], "{name}");
            assert!(run.app.modal.is_none(), "{name}");
        }
    }
}
