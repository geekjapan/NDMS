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
    let edits: [(&str, Edit); 4] = [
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
        assert_eq!(
            take.land(),
            [(60, 0., 1.), (64, 1., 1.), (40, 8., 1.)],
            "{name}"
        );
    }
}

/// Nota restores any step under a running take and places it on the restored tempo
/// (EngineHistory.cpp 96-130 and 211). history_tests.rs of 9742ddaa expected a refusal at 290.
#[test]
fn f2418_a_take_follows_history_that_moves_its_track_or_its_tempo() {
    type Edit = fn(TrackId, TrackId) -> Command;
    let edits: [(&str, Edit); 3] = [
        ("tempo", |_, _| Command::SetTempo { bpm: 90. }),
        ("track order", |_, track| Command::MoveTrack {
            track,
            index: 0,
        }),
        ("new track", |_, _| Command::CreateTrack {
            kind: ndms_session::TrackKind::Audio,
            name: "New".into(),
        }),
    ];
    for (name, edit) in edits {
        let mut take = Take::after(|first, second| vec![edit(first, second)]);
        let edited = take.session().document().manifest().clone();
        let target = take.session().track_id(0).unwrap();
        take.play(60, 0);
        take.capture().preview_test_clock(36_000);
        take.dispatch(Action::Undo);
        assert!(!take.session().can_undo(), "{name}");
        take.play(64, 2);
        take.capture().preview_test_clock(84_000);
        take.dispatch(Action::Redo);
        assert_eq!(take.session().document().manifest(), &edited, "{name}");
        take.play(67, 4);
        // The playhead keeps its sample. A beat is 24000 frames at 120 BPM and 32000 at 90.
        let recorded = if name == "tempo" {
            [(60, 0., 0.75), (64, 2., 1.), (67, 3., 0.75), (40, 8., 1.)]
        } else {
            [(60, 0., 1.), (64, 2., 1.), (67, 4., 1.), (40, 8., 1.)]
        };
        // The clip of the song is on the other track once the recorded one has moved ahead.
        let count = if target == take.first { 4 } else { 3 };
        let index = take.session().track_index(target).unwrap();
        take.land();
        assert_eq!(notes(take.track(index)), recorded[..count], "{name}");
    }
}

#[test]
fn f2418_a_take_that_started_after_an_undo_follows_its_redo() {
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
    take.capture().preview_test_clock(36_000);
    take.dispatch(Action::Redo);
    assert_eq!(
        take.session().document().manifest()["transport"]["bpm"],
        90.
    );
    take.play(64, 2);
    // A beat was 24000 frames for the first note. It is 32000 at 90 BPM.
    let recorded = [(60, 0., 1.), (64, 1.5, 0.75), (40, 8., 1.)];
    assert_eq!(take.land(), recorded);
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

/// Undo leaves the take to the next graph. Only a graph that does not carry the take ends it.
#[test]
fn f2418_a_take_that_follows_playback_accepts_undo_and_ends_on_a_graph_that_drops_it() {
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
    take.dispatch(Action::Undo);
    assert_eq!(take.track(1)["volume"], 1.0);
    assert!(!take.capture().stopping());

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

/// A recording of the Master over a steady tone, timed by the silent output like a real device.
struct LiveTake {
    app: Desktop,
    ctx: Context,
    _folder: tempfile::TempDir,
}

const TONE: [f32; 2] = [0.25, -0.125];

impl LiveTake {
    /// Record after `actions` on the first track, which plays the tone under this automation.
    fn after(
        playing: bool,
        count_in_bars: u8,
        lanes: Value,
        actions: impl FnOnce(TrackId) -> Vec<Action>,
    ) -> Self {
        let folder = tempfile::tempdir().unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![TONE; 960_000],
        }
        .write_wav(&folder.path().join("tone.wav"))
        .unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[folder.path().to_owned()])
            .unwrap()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120}, "tracks": [
                    {"type": 0, "volume": 1.0, "automation": lanes, "audioClips": [
                        {"sample": "tone.wav", "startBeat": 0, "lengthFrames": 960_000, "gain": 1}
                    ]},
                    {"type": 0, "armed": true, "recordInput": -1}
                ]
            }))
            .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(folder.path().to_owned());
        app.recording.settings.count_in_bars = count_in_bars;
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        for action in actions(track) {
            app.dispatch(action, &ctx);
        }
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.connect_recording_test_clock(session);
        if playing {
            app.playback.play_recording_test_clock();
        }
        let mut take = Self {
            app,
            ctx,
            _folder: folder,
        };
        take.run("playback", |app| {
            let ready = app
                .playback
                .input_clock()
                .is_some_and(|(_, frame)| frame > 0);
            app.playback
                .studio_ready(&app.workspace.as_ref().unwrap().session)
                && (ready || !playing)
        });
        take.app.recording_action(RecordingAction::Start, &take.ctx);
        assert!(
            take.app.recording.capturing(),
            "{:?}",
            take.app.recording.message
        );
        take
    }

    /// Run the parts of a window frame that drive audio until `ready`.
    fn run(&mut self, waiting_for: &str, ready: impl Fn(&mut Desktop) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            let app = &mut self.app;
            let activity = crate::playback::RecordingActivity {
                transport: app.recording.holds_transport(),
                strata: false,
            };
            let workspace = app.workspace.as_mut().unwrap();
            let tempo = &workspace.song.tempo;
            let session = &mut workspace.session;
            app.playback
                .tick(&self.ctx, session, tempo, 40., activity, |_| {});
            app.recording_tick(&self.ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback.apply_mix_previews(session, &[], None);
            if ready(app) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "waiting for {waiting_for}: {:?} {:?}",
                app.recording.message,
                app.playback.error
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn elapsed(app: &Desktop) -> f64 {
        let Phase::Capturing(capture) = &app.recording.phase else {
            panic!("the take stopped: {:?}", app.recording.message);
        };
        capture.arrangement_beat().map_or(0., |_| capture.elapsed())
    }

    fn record_more(&mut self) {
        let end = Self::elapsed(&self.app) + 0.1;
        self.run("the take", |app| Self::elapsed(app) >= end);
    }

    /// Undo or redo, and wait for the graph that plays the result.
    fn step(&mut self, action: Action) {
        let before = self.session().stamp();
        self.app.dispatch(action, &self.ctx);
        let stamp = self.session().stamp();
        assert_eq!(stamp.revision, before.revision + 1);
        self.run("the edited graph", |app| {
            app.playback.recording_test_snapshot().stamp.revision == stamp.revision
        });
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn volume(&self) -> f64 {
        self.session().document().manifest()["tracks"][0]["volume"]
            .as_f64()
            .unwrap()
    }

    /// What a graph made from the current project plays while the tone is steady.
    fn level(&self) -> [f32; 2] {
        let document = crate::playback::Playback::live_recording_document(self.session()).unwrap();
        let mut renderer = ndms_engine::Renderer::prepare(&document, 48_000).unwrap();
        renderer.render(9_600, 480).unwrap().frames[9_599]
    }

    /// Stop and return the take, which must have no fault or gap.
    fn stop(&mut self) -> Vec<[f32; 2]> {
        self.app.recording_action(RecordingAction::Stop, &self.ctx);
        self.run("the review", |app| !app.recording.capturing());
        let Phase::Review(review) = &self.app.recording.phase else {
            panic!("no take: {:?}", self.app.recording.message);
        };
        assert_eq!(review.report.problem, None);
        let audio = &review.recording.takes()[0].audio[0];
        assert_eq!((audio.missing_frames, review.report.bus_dropped), (0, 0));
        ndms_media::Audio::read(&audio.path).unwrap().frames
    }
}

/// The steady levels in a recording, in order.
fn levels(audio: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut levels: Vec<[f32; 2]> = audio
        .chunk_by(|a, b| a == b)
        .filter(|run| run.len() > 1_000)
        .map(|run| run[0])
        .collect();
    levels.dedup();
    levels
}

/// Nota swaps the graph under a running take (EngineHistory.cpp:96-130, EngineLifecycle.cpp:462).
/// The take continues on the new graph and records the change without a gap.
#[test]
fn f2418_a_take_that_follows_playback_records_the_fader_undo_moves() {
    for (playing, bars) in [(true, 0), (false, 0), (false, 1)] {
        let context = format!("playing {playing}, {bars} bars");
        let mut take = LiveTake::after(playing, bars, json!([]), |track| {
            vec![Action::Commands(vec![Command::SetVolume {
                track,
                value: 0.5,
            }])]
        });
        let mut expected = Vec::new();
        // The first Undo of a take with a count-in arrives before its first beat.
        if bars == 0 {
            take.record_more();
            expected.push(take.level());
        }
        for (action, volume) in [
            (Action::Undo, 1.0),
            (Action::Redo, 0.5),
            (Action::Undo, 1.0),
        ] {
            take.step(action);
            assert_eq!(take.volume(), volume, "{context}");
            take.record_more();
            expected.push(take.level());
        }
        let (quiet, loud) = (
            expected[expected.len() - 2][0],
            expected[expected.len() - 1][0],
        );
        assert_eq!(quiet * 2., loud, "{context}");
        let audio = take.stop();
        assert_eq!(levels(&audio), expected, "{context}");
        // After the clip's own fade in, each change ramps between the two levels without a dropout.
        let mut steady = audio.iter().skip_while(|[left, _]| *left < quiet);
        assert!(
            steady.all(|[left, _]| (quiet..=loud).contains(left)),
            "{context}"
        );

        // The take lands on the project that Undo left, as one step of its own.
        let clips = |take: &LiveTake| {
            let row = &take.session().document().manifest()["tracks"][1];
            row["audioClips"].as_array().map_or(0, Vec::len)
        };
        assert_eq!((clips(&take), take.volume()), (1, 1.0));
        take.app.dispatch(Action::Undo, &take.ctx);
        assert_eq!((clips(&take), take.volume()), (0, 1.0));
        assert!(!take.session().can_undo());
        take.app.dispatch(Action::Redo, &take.ctx);
        assert_eq!((clips(&take), take.volume()), (1, 1.0));
        if !playing {
            continue;
        }

        // A later edit replaces the value that the take held on the old graph.
        let track = take.session().track_id(0).unwrap();
        let quieter = Command::SetVolume { track, value: 0.25 };
        take.app
            .dispatch(Action::Commands(vec![quieter]), &take.ctx);
        take.run("the later fader", |app| {
            (app.playback.peak[0] - loud * 0.25).abs() < 1e-6
        });
    }
}

/// Nota publishes the restored graph under the take (EngineHistory.cpp 96-130).
/// history_tests.rs of 9742ddaa expected a refusal at 694.
#[test]
fn f2418_a_take_that_follows_playback_records_steps_that_need_a_new_graph() {
    type Edit = fn(TrackId) -> Vec<Command>;
    let edits: [(&str, Edit); 3] = [
        ("mute with a fader", |track| {
            vec![
                Command::SetMute { track, value: true },
                Command::SetVolume { track, value: 0.5 },
            ]
        }),
        ("tempo", |_| vec![Command::SetTempo { bpm: 90. }]),
        ("track order", |track| {
            vec![Command::MoveTrack { track, index: 1 }]
        }),
    ];
    for (name, edit) in edits {
        let mut take = LiveTake::after(true, 0, json!([]), |track| {
            vec![Action::Commands(edit(track))]
        });
        take.record_more();
        let mut expected = vec![take.level()];
        take.step(Action::Undo);
        assert!(!take.session().can_undo(), "{name}");
        take.record_more();
        expected.push(take.level());
        expected.dedup();
        let audio = take.stop();
        assert!(audio.len() >= 9_600, "{name}");
        assert_eq!(levels(&audio), expected, "{name}");
        assert_eq!(expected.len(), 1 + usize::from(name == "mute with a fader"));
    }
}

#[test]
fn f2418_a_take_that_follows_playback_records_every_mixer_control_in_a_step() {
    let mut take = LiveTake::after(true, 0, json!([]), |track| {
        vec![Action::Commands(vec![
            Command::SetVolume { track, value: 0.5 },
            Command::SetPan { track, value: 0.5 },
            Command::SetMasterVolume { volume: 0.75 },
            Command::SetMasterPan { pan: -0.25 },
            Command::RenameTrack {
                track,
                name: "Tone".into(),
            },
            Command::SetTrackColor {
                track,
                color_index: 3,
            },
        ])]
    });
    let mut expected = Vec::new();
    take.record_more();
    expected.push(take.level());
    for action in [Action::Undo, Action::Redo, Action::Undo] {
        take.step(action);
        take.record_more();
        expected.push(take.level());
    }
    assert_ne!(expected[0], expected[1]);
    assert_eq!(levels(&take.stop()), expected);
    let track = &take.session().document().manifest()["tracks"][0];
    assert!(track["name"] != "Tone" && track["colorIndex"] != 3);
}

/// Undo moves an automated fader's own value, but the lane keeps deciding what sounds until the
/// user takes the fader over by hand.
#[test]
fn f2418_a_take_that_follows_playback_leaves_an_automated_fader_to_its_lane() {
    for by_hand in [false, true] {
        let lane = json!([{"target": 0, "points": [{"beat": 0, "value": 0.5}]}]);
        let mut take = LiveTake::after(true, 0, lane, |track| {
            let mut actions = vec![Action::Commands(vec![Command::SetVolume {
                track,
                value: 0.25,
            }])];
            if !by_hand {
                actions.push(Action::ReenableAutomation);
            }
            actions
        });
        take.record_more();
        let mut expected = vec![take.level()];
        take.step(Action::Undo);
        assert_eq!(take.volume(), 1.0);
        take.record_more();
        expected.push(take.level());
        expected.dedup();
        assert_eq!(expected.len(), if by_hand { 2 } else { 1 });
        assert_eq!(
            levels(&take.stop()),
            expected,
            "taken over by hand: {by_hand}"
        );
    }
}
