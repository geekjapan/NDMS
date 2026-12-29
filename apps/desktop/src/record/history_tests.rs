// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_realtime::GraphStamp;
use ndms_recording::{MidiInput, RecordingSpan};
use serde_json::{Value, json};

use super::super::*;

struct Take {
    app: Desktop,
    ctx: Context,
    input: MidiInput,
    folder: tempfile::TempDir,
    first: TrackId,
    second: TrackId,
}

impl Take {
    /// Start recording MIDI on the first track after `edits`, one undo step each.
    fn after(edits: impl FnOnce(TrackId, TrackId) -> Vec<Command>) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [
                    {"type": 1, "armed": true, "volume": 1.0, "pan": 0.0, "midiClips": [
                        {"startBeat": 8, "lengthBeats": 4, "notes": [
                            {"pitch": 40, "start": 0, "length": 1}
                        ]}
                    ]},
                    {"type": 1, "volume": 1.0, "pan": 0.0}
                ]
            }))
            .unwrap();
        let ctx = Context::default();
        let folder = tempfile::tempdir().unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let first = session.track_id(0).unwrap();
        let second = session.track_id(1).unwrap();
        for edit in edits(first, second) {
            app.dispatch(Action::Commands(vec![edit]), &ctx);
        }
        let (capture, input) = Capture::synthetic_midi_preview(
            folder.path(),
            &app.workspace.as_ref().unwrap().session,
            RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            },
            &[0],
            true,
        );
        app.recording.phase = Phase::Capturing(Box::new(capture));
        Self {
            app,
            ctx,
            input,
            folder,
            first,
            second,
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn track(&self, index: usize) -> &Value {
        &self.session().document().manifest()["tracks"][index]
    }

    fn capture(&mut self) -> &mut Capture {
        let Phase::Capturing(capture) = &mut self.app.recording.phase else {
            panic!("the take stopped: {:?}", self.app.recording.message);
        };
        capture
    }

    fn dispatch(&mut self, action: Action) {
        self.app.dispatch(action, &self.ctx);
    }

    /// Play a one-beat note at 120 BPM.
    fn play(&mut self, pitch: u8, beat: u64) {
        let generation = self.session().stamp().generation;
        let start = beat * 24_000;
        for (frame, kind) in [
            (
                start,
                MidiEventKind::NoteOn {
                    note_id: beat + 1,
                    pitch,
                    velocity: 0.75,
                },
            ),
            (
                start + 24_000,
                MidiEventKind::NoteOff {
                    note_id: beat + 1,
                    pitch,
                    velocity: 0,
                },
            ),
        ] {
            let event = MidiEvent {
                frame_offset: 0,
                role: 0,
                channel: 0,
                track: 0,
                kind,
            };
            assert_eq!(self.input.push(generation, frame, &[event]), 1);
        }
        self.capture().preview_test_clock(start + 24_000);
    }

    /// Undo or redo, and check that the take blocks it.
    fn refused(&mut self, action: Action) {
        let stamp = self.session().stamp();
        let before = self.session().document().manifest().clone();
        self.dispatch(action);
        assert_eq!(self.session().stamp(), stamp);
        assert_eq!(self.session().document().manifest(), &before);
        assert_eq!(
            self.app.notice.as_ref().unwrap().message,
            "Finish recording before changing the project or transport."
        );
        assert!(!self.capture().stopping());
    }

    /// Stop, save over the open project, and return the notes that landed.
    fn land(&mut self) -> Vec<(u64, f64, f64)> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        self.dispatch(Action::Recording(RecordingAction::Stop));
        while self.app.recording.capturing() {
            self.app.recording_tick(&self.ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let path = self.folder.path().join("Landed.nota");
        files::TEST_DESTINATION.set(Some(path.clone()));
        self.dispatch(Action::Recording(RecordingAction::Save));
        while self.app.recording.capturing() {
            self.app.recording_tick(&self.ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(
            self.app.recording.message.as_deref(),
            Some(format!("Saved recording to {}", path.display()).as_str())
        );
        assert_eq!(
            self.session().document().manifest(),
            ProjectDocument::open(&path).unwrap().manifest()
        );
        assert!(!self.app.dirty());
        notes(self.track(0))
    }
}

fn notes(track: &Value) -> Vec<(u64, f64, f64)> {
    let mut notes: Vec<_> = track["midiClips"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|clip| {
            let origin = clip["startBeat"].as_f64().unwrap();
            clip["notes"].as_array().unwrap().iter().map(move |note| {
                (
                    note["pitch"].as_u64().unwrap(),
                    origin + note["start"].as_f64().unwrap_or(0.),
                    note["length"].as_f64().unwrap(),
                )
            })
        })
        .collect();
    notes.sort_by(|a, b| a.1.total_cmp(&b.1));
    notes
}

#[test]
fn f2418_undo_and_redo_move_the_mixer_while_a_take_keeps_every_note() {
    let mut take = Take::after(|first, second| {
        vec![
            Command::SetPan {
                track: second,
                value: 0.5,
            },
            Command::SetVolume {
                track: first,
                value: 0.25,
            },
        ]
    });
    take.play(60, 0);
    take.dispatch(Action::Undo);
    assert_eq!(take.track(0)["volume"], 1.0);
    assert_eq!(take.track(1)["pan"], 0.5);
    take.play(64, 1);
    take.dispatch(Action::Undo);
    assert_eq!(take.track(1)["pan"], 0.0);
    take.play(67, 2);
    take.dispatch(Action::Redo);
    assert_eq!(take.track(1)["pan"], 0.5);
    assert!(take.session().can_redo());
    take.play(72, 3);
    assert!(take.app.dirty());

    let recorded = [
        (60, 0., 1.),
        (64, 1., 1.),
        (67, 2., 1.),
        (72, 3., 1.),
        (40, 8., 1.),
    ];
    assert_eq!(take.land(), recorded);
    assert_eq!(take.track(0)["volume"], 1.0);
    assert_eq!(take.track(1)["pan"], 0.5);

    // The whole take is one step on top of the mixer steps that were left.
    take.dispatch(Action::Undo);
    assert_eq!(notes(take.track(0)), [(40, 8., 1.)]);
    assert_eq!(take.track(1)["pan"], 0.5);
    take.dispatch(Action::Undo);
    assert_eq!(take.track(1)["pan"], 0.0);
    assert!(!take.session().can_undo());
    take.dispatch(Action::Redo);
    take.dispatch(Action::Redo);
    assert_eq!(notes(take.track(0)), recorded);
    assert_eq!(take.track(1)["pan"], 0.5);
    assert!(!take.app.dirty());
}

#[test]
fn f2418_a_take_refuses_history_that_would_move_or_reroute_it() {
    type Edit = fn(TrackId, TrackId) -> Command;
    let edits: [(&str, Edit); 7] = [
        ("tempo", |_, _| Command::SetTempo { bpm: 90. }),
        ("loop", |_, _| Command::SetLoop {
            enabled: true,
            start_beat: 0.,
            end_beat: 4.,
        }),
        ("armed track", |_, track| Command::SetArmed {
            track,
            value: true,
        }),
        ("monitoring", |track, _| Command::SetInputMonitor {
            track,
            value: true,
        }),
        ("track order", |_, track| Command::MoveTrack {
            track,
            index: 0,
        }),
        ("new track", |_, _| Command::CreateTrack {
            kind: ndms_session::TrackKind::Audio,
            name: "New".into(),
        }),
        ("MIDI input", |track, _| Command::SetTrackMidiInput {
            track,
            input: ndms_session::MidiInputRouting::Ports(Default::default()),
        }),
    ];
    for (name, edit) in edits {
        // Only the fader on top of the edit may move.
        let mut take = Take::after(|first, second| {
            vec![
                edit(first, second),
                Command::SetVolume {
                    track: second,
                    value: 0.25,
                },
            ]
        });
        let index = take.session().track_index(take.second).unwrap();
        take.play(60, 0);
        take.dispatch(Action::Undo);
        assert_eq!(take.track(index)["volume"], 1.0, "{name}");
        take.refused(Action::Undo);
        take.dispatch(Action::Redo);
        assert_eq!(take.track(index)["volume"], 0.25, "{name}");
        take.play(64, 1);
        if name != "track order" {
            let beats = if name == "tempo" { 0.75 } else { 1. };
            assert_eq!(
                take.land(),
                [(60, 0., beats), (64, beats, beats), (40, 8., 1.)],
                "{name}"
            );
        }
    }
}

#[test]
fn f2418_a_take_refuses_to_redo_an_edit_that_would_move_it() {
    let mut take = Take::after(|_, _| vec![Command::SetTempo { bpm: 90. }]);
    take.app.recording.phase = Phase::Idle;
    take.dispatch(Action::Undo);
    let (capture, input) = Capture::synthetic_midi_preview(
        take.folder.path(),
        &take.app.workspace.as_ref().unwrap().session,
        RecordingSpan {
            start: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        },
        &[0],
        true,
    );
    take.app.recording.phase = Phase::Capturing(Box::new(capture));
    take.input = input;
    take.play(60, 0);
    take.refused(Action::Redo);
    assert_eq!(take.land(), [(60, 0., 1.), (40, 8., 1.)]);
}

#[test]
fn f2418_a_take_keeps_its_automation_instead_of_undoing_an_older_fader() {
    // A controller holds its value until the take stops. A released fader has already written.
    for released in [false, true] {
        let mut take = Take::after(|_, track| vec![Command::SetVolume { track, value: 0.5 }]);
        take.play(60, 0);
        let volume = Command::SetVolume {
            track: take.first,
            value: 0.25,
        };
        if released {
            let stamp = take.session().stamp();
            take.dispatch(Action::PanelCommands(stamp, vec![volume]));
        } else {
            take.dispatch(Action::ControllerCommands(vec![volume]));
        }
        assert_eq!(take.app.parameter_recording_pending(), !released);
        take.play(64, 1);
        take.refused(Action::Undo);
        assert_eq!(take.land(), [(60, 0., 1.), (64, 1., 1.), (40, 8., 1.)]);
        let points = &take.track(0)["automation"][0]["points"];
        assert_eq!(
            points[1],
            json!({"beat": 1.0, "value": 0.25}),
            "released {released}"
        );
        assert_eq!(take.track(1)["volume"], 0.5);
    }
}

/// The audio callback ends a take that follows playback when the project revision changes.
#[test]
fn f2418_a_take_that_follows_playback_refuses_undo_because_a_new_graph_would_end_it() {
    let mut take = Take::after(|_, track| vec![Command::SetVolume { track, value: 0.5 }]);
    let stamp = take.session().stamp();
    let graph = |revision| GraphStamp {
        generation: stamp.generation,
        revision,
    };
    let renderer =
        |take: &Take| ndms_engine::Renderer::prepare(take.session().document(), 48_000).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer(&take), graph(stamp.revision));
    control.play();
    let pass = control.start_session_pass(graph(stamp.revision)).unwrap();
    take.capture().expect_session_snapshot(pass);
    audio.process(&mut vec![[0.; 2]; 24_000]);
    while let Some(event) = control.poll_session_event() {
        take.capture().session_event(event);
    }
    take.play(60, 0);
    take.refused(Action::Undo);

    let next = renderer(&take);
    control.publish(graph(stamp.revision + 1), next).unwrap();
    audio.process(&mut vec![[0.; 2]; 480]);
    while let Some(event) = control.poll_session_event() {
        take.capture().session_event(event);
    }
    assert!(take.capture().stopping());
}

#[test]
fn f2418_solo_during_automation_recording_stays_when_undo_drops_the_pass() {
    let ctx = Context::default();
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion": 39, "tracks": [
            {"type": 0, "volume": 1.0, "mute": true}, {"type": 0, "volume": 1.0}
        ]}))
        .unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(document, &ctx, false));
    fn session(app: &Desktop) -> &ProjectSession {
        &app.workspace.as_ref().unwrap().session
    }
    let track = session(&app).track_id(0).unwrap();
    let press = |app: &mut Desktop, command| {
        let stamp = session(app).stamp();
        app.dispatch(Action::PanelCommands(stamp, vec![command]), &ctx);
    };
    press(&mut app, Command::SetPan { track, value: 0.5 });
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 2.0;
    app.dispatch(
        Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.25 }]),
        &ctx,
    );
    assert!(app.parameter_recording_pending());
    app.playback.beat = 3.0;
    press(&mut app, Command::SetSolo { track, value: true });
    assert!(app.parameter_recording_pending());
    app.playback.beat = 4.0;

    let row = |app: &Desktop| session(app).document().manifest()["tracks"][0].clone();
    let solo = |row: &Value| [row["solo"] == true, row["mute"] == true];
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(solo(&row(&app)), [true, false]);
    assert_eq!(row(&app)["volume"], 1.0);
    assert_eq!(row(&app)["pan"], 0.5);
    assert!(row(&app)["automation"].is_null());

    app.dispatch(Action::Redo, &ctx);
    assert_eq!(solo(&row(&app)), [true, false]);
    let points = &row(&app)["automation"][0]["points"];
    assert_eq!(points[1], json!({"beat": 2.0, "value": 0.25}));
    assert_eq!(points[2], json!({"beat": 4.0, "value": 0.25}));

    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    assert!(row(&app)["pan"].is_null());
    assert!(!session(&app).can_undo());
    press(
        &mut app,
        Command::SetSolo {
            track,
            value: false,
        },
    );
    assert_eq!(solo(&row(&app)), [false, true]);
    assert!(session(&app).can_redo());
}
