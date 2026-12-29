// SPDX-License-Identifier: AGPL-3.0-only
//! Recording what other tracks send, as Nota ea4778c2 gathers it for a receiver
//! (RenderMidiAndSynth.cpp:845-978) and records it (RenderLiveMidi.cpp:400-505, 600-790).
//! A beat is 24000 frames. The clock moves only when a test steps it.

use super::keyboard_tests::finish;
use super::routed::{Plan, Sink, Start, Window};
use super::*;
use crate::playback::routed_midi::RoutedMidiHub;
use crate::record::{Phase, RecordingAction, stepped::SteppedClock};
use crate::studio::StudioPlayback;
use crate::{Action, Desktop, Workspace};
use eframe::egui::Context;
use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
use ndms_midi::MidiEvent;
use ndms_realtime::{GraphStamp, RoutedMidi, RoutedMidiKind};
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

const SOURCE: usize = 0;
const TAKE: usize = 1;

struct Song {
    ctx: Context,
    app: Desktop,
    clock: SteppedClock,
    _root: tempfile::TempDir,
}

/// A source with these fields, and an armed track that listens to it and to nothing else.
fn pair(source: Value, take: Value) -> Value {
    let mut tracks = json!([
        {"type":1,"instrument":{"kind":0}},
        {"type":1,"instrument":{"kind":0},"armed":true,"midiFromTracks":[0],"midiInputs":[]}
    ]);
    for (track, fields) in [(SOURCE, source), (TAKE, take)] {
        for (key, value) in fields.as_object().unwrap() {
            tracks[track][key] = value.clone();
        }
    }
    tracks
}

fn clip(notes: &[(f64, f64, u8)]) -> Value {
    let notes: Vec<_> = (notes.iter())
        .map(|&(start, length, pitch)| {
            json!({"start":start,"length":length,"pitch":pitch,"velocity":0.5})
        })
        .collect();
    json!([{"startBeat":0.0,"lengthBeats":16.0,"notes":notes}])
}

impl Song {
    fn open(tracks: Value) -> Self {
        Self::with_transport(tracks, json!({"bpm":120}))
    }

    fn with_transport(tracks: Value, transport: Value) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "uid":"0d9f2cf1-5f0b-4a39-8a0a-5e4f4c5f6a11",
                "transport":transport, "sceneCount":2, "session":{"launchQuant":0},
                "tracks":tracks,
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.path().to_owned());
        let clock = SteppedClock::connect(&mut app);
        let mut song = Self {
            ctx,
            app,
            clock,
            _root: root,
        };
        song.steps(1);
        song
    }

    fn tick(app: &mut Desktop, ctx: &Context) {
        let workspace = app.workspace.as_mut().unwrap();
        app.playback.tick(
            ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            64.,
            crate::playback::RecordingActivity {
                transport: app.recording.holds_transport(),
                strata: false,
            },
            |_| {},
        );
        app.recording_tick(ctx);
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Desktop) -> bool) {
        let ctx = &self.ctx;
        self.clock.run_until(&mut self.app, what, |app| {
            Self::tick(app, ctx);
            done(app)
        });
    }

    fn steps(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.clock.step(&mut self.app);
            Self::tick(&mut self.app, &self.ctx);
        }
    }

    fn act(&mut self, action: Action) {
        self.app.dispatch(action, &self.ctx);
    }

    fn track(&self, index: usize) -> ndms_session::TrackId {
        let session = &self.app.workspace.as_ref().unwrap().session;
        session.track_id(index).unwrap()
    }

    fn play(&mut self) {
        self.app.playback.play_recording_test_clock();
        self.steps(1);
    }

    /// Render until this song frame has sounded.
    fn reach(&mut self, frame: u64) {
        self.until("the song position", |app| {
            app.playback.test_clock_position() >= frame
        });
    }

    fn record(&mut self) {
        self.act(Action::Recording(RecordingAction::Start));
        self.until("the take", |app| {
            matches!(&app.recording.phase, Phase::Capturing(capture)
                if capture.arrangement_beat().is_some())
        });
    }

    /// Somebody plays the source track.
    fn live(&mut self, track: usize, kind: LiveMidiKind) {
        let control = self.app.playback.recording_preview_control().unwrap();
        let event = MidiWireEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel: 2,
            kind,
        };
        let stamp = control.requested_stamp();
        control
            .enqueue_live_midi(stamp, &[LiveMidiEvent::new(event)])
            .unwrap();
    }

    fn stop(&mut self) {
        self.act(Action::Recording(RecordingAction::Stop));
        self.until("the finished take", |app| !app.recording.capturing());
    }

    /// Stop, save, and undo and redo the take. Returns the saved tracks.
    fn finish(mut self) -> Value {
        self.stop();
        finish(self.app, &self.ctx)["tracks"].clone()
    }
}

const LIVE: u64 = 1 << 63;

fn on(id: u64, pitch: u8) -> LiveMidiKind {
    LiveMidiKind::NoteOn {
        note_id: LIVE | id,
        pitch,
        velocity: 0.75,
    }
}

fn off(id: u64, pitch: u8) -> LiveMidiKind {
    LiveMidiKind::NoteOff {
        note_id: LIVE | id,
        pitch,
        velocity: 0,
    }
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

/// The start, length and pitch of every note, in song beats.
fn notes(clips: &Value) -> Vec<(f64, f64, u64)> {
    let clips = clips.as_array().into_iter().flatten();
    let mut notes: Vec<_> = clips
        .flat_map(|clip| {
            let start = clip["startBeat"].as_f64().unwrap_or(0.0);
            let notes = clip["notes"].as_array().into_iter().flatten();
            notes.map(move |note| {
                (
                    start + number(&note["start"]),
                    number(&note["length"]),
                    note["pitch"].as_u64().unwrap(),
                )
            })
        })
        .collect();
    notes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    notes
}

fn close(left: f64, right: f64) -> bool {
    (left - right).abs() < 1e-9
}

#[track_caller]
fn assert_notes(found: &[(f64, f64, u64)], expected: &[(f64, f64, u64)]) {
    let same = found.len() == expected.len()
        && (found.iter().zip(expected))
            .all(|(a, b)| close(a.0, b.0) && close(a.1, b.1) && a.2 == b.2);
    assert!(same, "found {found:?}, expected {expected:?}");
}

#[test]
fn f0694_a_take_from_the_stop_records_the_source_after_its_effects_and_before_its_own() {
    // Scale moves the source up an octave. The recorded track's own effect moves its sound
    // down, not its take. A mute or a solo elsewhere changes what is heard, not what is sent.
    let source = json!({
        "midiClips": clip(&[(0.25, 0.25, 60), (1.0, 0.5, 67)]), "mute": true,
        "midiEffects": [{"kind":2,"bypass":false,"params":[0,1,12]}]
    });
    let take = json!({"midiEffects": [{"kind":2,"bypass":false,"params":[0,1,-12]}]});
    let mut tracks = pair(source, take);
    let other = json!({"type":1,"instrument":{"kind":0},"solo":true});
    tracks.as_array_mut().unwrap().push(other);
    let mut song = Song::open(tracks);
    song.record();
    song.reach(2 * 24_000);
    let tracks = song.finish();
    let recorded = &tracks[TAKE]["midiClips"];
    assert_notes(&notes(recorded), &[(0.25, 0.25, 72), (1.0, 0.5, 79)]);
    assert_eq!(recorded[0]["notes"][0]["velocity"], 0.5);
    assert_eq!(recorded[0]["notes"][0]["channel"], 1);
    assert_eq!(notes(&tracks[SOURCE]["midiClips"]).len(), 2);
    assert!(tracks[2]["midiClips"].is_null());
}

#[test]
fn f0694_a_latency_correction_leaves_the_notes_of_a_source_in_place() {
    // Nota stamps both live and routed MIDI at the rendered block. Only audio is moved.
    let mut song = Song::open(pair(
        json!({"midiClips": clip(&[(0.25, 0.25, 60)])}),
        json!({}),
    ));
    song.app.recording.settings.delay_in = 960;
    song.app.recording.settings.delay_out = 1_440;
    song.record();
    song.reach(24_000);
    let tracks = song.finish();
    assert_notes(&notes(&tracks[TAKE]["midiClips"]), &[(0.25, 0.25, 60)]);
}

#[test]
fn f0694_a_rolling_take_keeps_the_start_of_what_a_source_already_holds() {
    let mut song = Song::open(pair(
        json!({"midiClips": clip(&[(0.25, 1.5, 60), (2.0, 0.25, 62)])}),
        json!({}),
    ));
    song.play();
    song.reach(24_000);
    song.record();
    song.reach(3 * 24_000);
    let tracks = song.finish();
    // RenderLiveMidi.cpp:660-671 records a held key from its press.
    let expected = [(0.25, 1.5, 60), (2.0, 0.25, 62)];
    assert_notes(&notes(&tracks[TAKE]["midiClips"]), &expected);
}

#[test]
fn f0694_a_restarted_take_records_a_held_note_from_where_it_starts_again() {
    let mut song = Song::open(pair(
        json!({"midiClips": clip(&[(0.25, 1.5, 60), (2.0, 0.25, 62)])}),
        json!({}),
    ));
    song.app.playback.seek(1.0);
    song.play();
    song.reach(30_000);
    song.record();
    song.reach(40_000);
    let Phase::Capturing(capture) = &song.app.recording.phase else {
        unreachable!();
    };
    let first = capture.directory().to_owned();
    song.act(Action::Recording(RecordingAction::RetryTake));
    song.until("the restarted take", |app| {
        matches!(&app.recording.phase, Phase::Capturing(capture)
            if capture.directory() != first && capture.arrangement_beat().is_some())
    });
    song.reach(3 * 24_000);
    let tracks = song.finish();
    // The song is back at beat 1, where the clip's note already sounds.
    let expected = [(1.0, 0.75, 60), (2.0, 0.25, 62)];
    assert_notes(&notes(&tracks[TAKE]["midiClips"]), &expected);
}

#[test]
fn f0694_a_count_in_records_what_somebody_plays_on_the_source() {
    let mut song = Song::open(pair(json!({}), json!({})));
    song.app.recording.settings.count_in_bars = 1;
    song.app.playback.seek(4.0);
    song.act(Action::Recording(RecordingAction::Start));
    song.steps(4);
    song.live(SOURCE, on(1, 60));
    song.live(
        SOURCE,
        LiveMidiKind::ControlChange {
            controller: 1,
            value: 127,
        },
    );
    song.until("the downbeat", |app| {
        matches!(&app.recording.phase, Phase::Capturing(capture)
            if capture.arrangement_beat().is_some())
            && app.playback.test_clock_position() >= 4 * 24_000 + 12_000
    });
    song.live(SOURCE, off(1, 60));
    song.steps(20);
    let tracks = song.finish();
    let recorded = &tracks[TAKE]["midiClips"][0];
    // Played in the count-in's fifth or sixth block of 512 frames, and kept as a pickup.
    let found = notes(&json!([recorded]));
    let [(start, length, 60)] = found[..] else {
        panic!("{recorded}");
    };
    let frames = start * 24_000.0;
    assert!(
        (4 * 512..=7 * 512).contains(&(frames.round() as i64)),
        "{frames}"
    );
    assert!(start + length > 4.5, "{recorded}");
    // RecordingMidiFold.cpp:485-504 moves the clip's start back for a controller as well.
    assert!(number(&recorded["startBeat"]) <= start);
    let curve = &recorded["controllers"][0];
    assert_eq!(curve["ctl"], 1);
    assert_eq!(curve["values"][0], 1.0);
}

#[test]
fn f0694_live_keys_controllers_and_bends_of_a_source_reach_the_take() {
    let mut song = Song::open(pair(json!({}), json!({})));
    song.live(
        SOURCE,
        LiveMidiKind::ControlChange {
            controller: 64,
            value: 100,
        },
    );
    song.steps(2);
    song.record();
    song.reach(6_000);
    song.live(SOURCE, on(1, 60));
    song.reach(12_000);
    song.live(
        SOURCE,
        LiveMidiKind::Expression {
            note_id: LIVE | 1,
            pitch: 60,
            dimension: ndms_midi::ExpressionDimension::Pitch,
            value: 0.5,
        },
    );
    song.live(SOURCE, LiveMidiKind::PitchBend { value: 16_383 });
    song.reach(24_000);
    song.live(SOURCE, off(1, 60));
    song.live(
        SOURCE,
        LiveMidiKind::ControlChange {
            controller: 64,
            value: 0,
        },
    );
    song.reach(36_000);
    let tracks = song.finish();
    let recorded = &tracks[TAKE]["midiClips"][0];
    assert_eq!(recorded["notes"].as_array().unwrap().len(), 1, "{recorded}");
    let note = &recorded["notes"][0];
    let within = |value: f64, frame: f64| (0.0..=1_024.0).contains(&(value * 24_000.0 - frame));
    assert!(within(number(&note["start"]), 6_000.0), "{note}");
    assert!(
        within(number(&note["start"]) + number(&note["length"]), 24_000.0),
        "{note}"
    );
    assert_eq!(note["velocity"], 0.75);
    assert!(note.to_string().contains("0.5"), "{note}");
    let curves = recorded["controllers"].as_array().unwrap();
    let points = |controller: u64| -> Vec<(f64, f64)> {
        let curve = curves.iter().find(|curve| curve["ctl"] == controller);
        let list = |key: &str| curve.unwrap()[key].as_array().unwrap().clone();
        (list("beats").iter().map(number))
            .zip(list("values").iter().map(number))
            .collect()
    };
    // The pedal was down before the take. RenderLiveMidi.cpp:645-659 starts the lane with it.
    let pedal = points(64);
    assert_eq!(pedal.first(), Some(&(0.0, 1.0)), "{recorded}");
    assert_eq!(pedal.last().unwrap().1, 0.0, "{recorded}");
    assert!(within(pedal.last().unwrap().0, 24_000.0), "{recorded}");
    // MpeInput.cpp:39 decodes the top of the wheel to 1.
    let wheel = points(128)[0];
    assert!(within(wheel.0, 12_000.0) && wheel.1 == 1.0, "{recorded}");
}

#[test]
fn f0694_a_session_slot_of_the_source_is_recorded_as_it_plays() {
    let slot = json!({"sessionSlots": [{
        "scene": 0, "lengthBeats": 1.0,
        "notes": [{"start":0.25,"length":0.25,"pitch":67,"velocity":0.5}]
    }]});
    let mut song = Song::open(pair(slot, json!({})));
    song.play();
    song.record();
    let track = song.track(SOURCE);
    song.act(Action::Studio(StudioPlayback::LaunchSlot {
        track,
        scene: 0,
    }));
    song.steps(4 * 47);
    let tracks = song.finish();
    let found = notes(&tracks[TAKE]["midiClips"]);
    assert!((3..=4).contains(&found.len()), "{found:?}");
    let first = found[0].0;
    for (pass, note) in found.iter().enumerate() {
        assert!(close(note.0, first + pass as f64), "{found:?}");
        assert!(close(note.1, 0.25) && note.2 == 67, "{found:?}");
    }
}

#[test]
fn f0694_a_slot_note_held_through_a_jump_is_in_the_next_take() {
    // RenderBlockLoop.cpp:427-429 leaves a source alone while it plays a slot.
    let slot = json!({"sessionSlots": [{
        "scene": 0, "lengthBeats": 8.0,
        "notes": [{"start":0.0,"length":7.0,"pitch":67,"velocity":0.5}]
    }]});
    let mut song = Song::open(pair(slot, json!({})));
    song.play();
    let track = song.track(SOURCE);
    song.act(Action::Studio(StudioPlayback::LaunchSlot {
        track,
        scene: 0,
    }));
    song.steps(20);
    song.app.playback.seek(16.0);
    song.steps(4);
    song.record();
    song.steps(47);
    let tracks = song.finish();
    let found = notes(&tracks[TAKE]["midiClips"]);
    let pitches: Vec<_> = found.iter().map(|note| note.2).collect();
    assert_eq!(pitches, [67], "{found:?}");
}

#[test]
fn f0694_every_loop_pass_of_a_source_is_recorded() {
    // The second note crosses the end of the loop, where its clip lets go of it.
    let source = json!({"midiClips": clip(&[(0.25, 0.25, 60), (0.75, 1.0, 64)])});
    let transport = json!({"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1});
    let mut song = Song::with_transport(pair(source, json!({})), transport);
    song.record();
    song.live(SOURCE, on(1, 72));
    song.steps(30);
    song.live(SOURCE, off(1, 72));
    song.steps(3 * 47);
    let tracks = song.finish();
    let found = notes(&tracks[TAKE]["midiClips"]);
    let clip_notes: Vec<_> = found.iter().filter(|note| note.2 != 72).copied().collect();
    // Overdub folds the passes onto each other. One pitch at one place is one note.
    assert!(!clip_notes.is_empty(), "{found:?}");
    for note in &clip_notes {
        let expected = if note.2 == 60 {
            (0.25, 0.25)
        } else {
            (0.75, 0.25)
        };
        assert!(
            close(note.0, expected.0) && close(note.1, expected.1),
            "{found:?}"
        );
    }
    assert!(clip_notes.iter().any(|note| note.2 == 60));
    assert!(clip_notes.iter().any(|note| note.2 == 64));
    assert_eq!(found.iter().filter(|note| note.2 == 72).count(), 1);
}

#[test]
fn f0694_a_slot_take_records_its_source_from_the_stop_and_across_loop_wraps() {
    let source = json!({"midiClips": clip(&[(0.25, 0.25, 60), (0.75, 0.125, 64)])});
    let transport = json!({"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1});
    for (rolling, bars) in [(false, 0), (false, 1), (true, 0)] {
        let mut song = Song::with_transport(pair(source.clone(), json!({})), transport.clone());
        song.app.recording.settings.count_in_bars = bars;
        if rolling {
            song.play();
            // The song has wrapped before the take is planned.
            song.steps(2 * 47 + 5);
        }
        let track = song.track(TAKE);
        song.act(Action::Recording(RecordingAction::RecordSlot {
            track,
            scene: 0,
        }));
        // The song stands still through a count-in.
        song.until("the slot take", |app| {
            matches!(app.recording.phase, Phase::Capturing(_))
                && app.playback.test_clock_position() > 0
        });
        let from = song.app.playback.test_clock_position();
        for step in 1..=2 * 47 + 10 {
            song.clock.step(&mut song.app);
            // The stepped input stands still through a count-in. Live input does not.
            let played = u64::from(bars) * 4 * BEAT + step * 512;
            if bars != 0 {
                set_input_frame(Some(played));
            }
            Song::tick(&mut song.app, &song.ctx);
        }
        song.stop();
        let message = song.app.recording.message.clone();
        let session = &song.app.workspace.as_ref().unwrap().session;
        let tracks = &session.document().manifest()["tracks"];
        let slot = &tracks[TAKE]["sessionSlots"][0];
        let found = notes(&json!([slot]));
        assert!(found.len() >= 4, "{rolling} {bars}: {slot} {message:?}");
        // The take runs on while the song goes back, so every pass lies a beat later.
        let origin = if rolling { found[0].0 } else { 0.25 };
        let sixty: Vec<_> = found.iter().filter(|note| note.2 == 60).collect();
        let offset = if found[0].2 == 60 {
            origin
        } else {
            origin + 0.5
        };
        for (pass, note) in sixty.iter().enumerate() {
            assert!(
                close(note.0, offset + pass as f64) && close(note.1, 0.25),
                "{rolling} {bars} from {from}: {found:?}"
            );
        }
    }
}

/// The receiving end of a take alone, with a stream that the test writes. The take rolls from
/// frame 0 of the song at clock 100, and its recorder is real.
struct Desk {
    session: ProjectSession,
    hub: RoutedMidiHub,
    lanes: Sink,
    recorder: Recorder,
    clock: u64,
    items: Vec<RoutedMidi>,
    _root: tempfile::TempDir,
}

const START: u64 = 100;
const BEAT: u64 = 24_000;

impl Desk {
    fn new(tracks: Value) -> Self {
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks}))
            .unwrap();
        let session = ProjectSession::new(document);
        let root = tempfile::tempdir().unwrap();
        let config = RecordingConfig {
            generation: 1,
            sample_rate: 48_000,
            start_frame: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: vec![],
            midi: vec![MidiRoute {
                track: TAKE,
                mode: MidiMode::Overdub,
            }],
            session_slots: false,
            audio_queue_frames: 16,
            event_queue_capacity: 512,
        };
        let (stream, recorder) = ndms_recording::open(root.path(), config).unwrap();
        let plan = Plan {
            lanes: vec![(TAKE, session.track_id(TAKE).unwrap())],
            start: Start::Rolling { retake: false },
            automated: [(TAKE, 11)].into(),
        };
        let mut desk = Self {
            session,
            hub: RoutedMidiHub::default(),
            lanes: Sink::new(stream.midi, Some(plan)),
            recorder,
            clock: 0,
            items: Vec::new(),
            _root: root,
        };
        desk.graph();
        desk.at(
            START,
            RoutedMidiKind::Rolling {
                frame: 0,
                looped: 0,
            },
        );
        desk
    }

    /// Something happens at this clock.
    fn at(&mut self, clock: u64, kind: RoutedMidiKind) {
        self.clock = clock;
        self.items.push(RoutedMidi { clock, kind });
    }

    /// The song as it is now reaches the output.
    fn graph(&mut self) {
        self.hub.follow(&self.session);
        let stamp = self.session.stamp();
        let stamp = GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        self.at(self.clock, RoutedMidiKind::Graph(stamp));
        self.at(self.clock, RoutedMidiKind::Restarted);
    }

    /// The song changes, and its graph plays from this clock on.
    fn edit(&mut self, clock: u64, command: Command) {
        let stamp = self.session.stamp();
        self.session.apply(stamp, &[command]).unwrap();
        self.clock = clock;
        self.graph();
    }

    fn sends(&mut self, clock: u64, track: usize, kind: LiveMidiKind) {
        let event = MidiWireEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel: 5,
            kind,
        };
        let frame = clock.checked_sub(START);
        self.at(clock, RoutedMidiKind::Event { frame, event });
    }

    /// The player's own key or controller at a frame of the take.
    fn plays(&mut self, frame: u64, kind: LiveMidiKind) {
        let event = MidiEvent {
            frame_offset: 0,
            track: TAKE,
            role: 0,
            channel: 3,
            kind,
        };
        self.lanes.push(1, frame, &[event]);
    }

    /// Everything before this frame has been rendered and heard.
    fn run(&mut self, frame: u64) -> Result<(), String> {
        let items = std::mem::take(&mut self.items);
        let batch = self.hub.feed(items, START + frame, 0);
        self.lanes.receive(&batch);
        self.lanes.enter(Some(window(frame)));
        self.lanes.run()
    }

    fn finish(mut self, frame: u64) -> Value {
        self.run(frame).unwrap();
        assert!(!self.lanes.pending_at(frame));
        self.lanes.finish(Some(frame));
        drop(self.lanes);
        let recording = self.recorder.finish(frame).unwrap();
        let path = self._root.path().join("desk.nota");
        // The take belongs to the song that it began in.
        let saved = recording
            .commit(&self.session, self.session.stamp(), &path)
            .unwrap();
        let clips = &saved.manifest()["tracks"][TAKE]["midiClips"];
        assert_eq!(clips.as_array().map_or(0, Vec::len), 1, "{clips}");
        clips[0].clone()
    }
}

fn window(frame: u64) -> Window {
    Window {
        generation: 1,
        start: 0,
        first: 0,
        now: frame.cast_signed(),
        end: None,
        seeded: true,
    }
}

fn clip_note(id: u64, pitch: u8, on: bool) -> LiveMidiKind {
    if on {
        LiveMidiKind::NoteOn {
            note_id: id,
            pitch,
            velocity: 0.5,
        }
    } else {
        LiveMidiKind::NoteOff {
            note_id: id,
            pitch,
            velocity: 0,
        }
    }
}

/// Note edges as frames of the take.
fn edges(clip: &Value) -> Vec<(i64, i64, u64)> {
    let frames = |beats: f64| (beats * BEAT as f64).round() as i64;
    (notes(&json!([clip])).into_iter())
        .map(|(start, length, pitch)| (frames(start), frames(start + length), pitch))
        .collect()
}

fn curve(clip: &Value, controller: u8) -> Vec<(i64, f64)> {
    let start = number(&clip["startBeat"]);
    let curves = clip["controllers"].as_array().into_iter().flatten();
    curves
        .filter(|curve| curve["ctl"] == controller)
        .flat_map(|curve| {
            let list = |key: &str| curve[key].as_array().unwrap().clone();
            list("beats").into_iter().zip(list("values"))
        })
        .map(|(beat, value)| {
            let frame = ((start + number(&beat)) * BEAT as f64).round();
            (frame as i64, number(&value))
        })
        .collect()
}

fn three() -> Value {
    json!([
        {"type":1,"instrument":{"kind":0}},
        {"type":1,"instrument":{"kind":0},"armed":true,"midiFromTracks":[0, 2]},
        {"type":1,"instrument":{"kind":0}}
    ])
}

/// Begin the take where the song starts to roll.
fn rolling(tracks: Value) -> Desk {
    let mut desk = Desk::new(tracks);
    desk.at(START, RoutedMidiKind::Take { frame: 0 });
    desk
}

#[test]
fn f0694_a_deleted_source_lets_go_of_its_notes_and_controllers() {
    let mut desk = rolling(three());
    desk.sends(START + 10, 0, clip_note(1, 60, true));
    desk.sends(START + 10, 0, LiveMidiKind::controller(1, 0.5));
    desk.sends(START + 20, 2, clip_note(1, 64, true));
    desk.run(1_000).unwrap();
    // The song has fewer tracks now, and everything after the deleted one has moved up.
    let track = desk.session.track_id(0).unwrap();
    let origin = desk.session.document().clone();
    desk.edit(START + 2_000, Command::DeleteTrack { track });
    desk.sends(START + 2_000, 1, clip_note(1, 64, true));
    desk.sends(START + 3_000, 1, clip_note(1, 64, false));
    desk.sends(START + 4_000, 1, clip_note(2, 65, true));
    desk.sends(START + 5_000, 1, clip_note(2, 65, false));
    desk.run(6_000).unwrap();
    desk.session = ProjectSession::new(origin);
    let clip = desk.finish(6_000);
    assert_eq!(
        edges(&clip),
        [(10, 2_000, 60), (20, 3_000, 64), (4_000, 5_000, 65)],
        "{clip}"
    );
    assert_eq!(curve(&clip, 1), [(10, 0.5), (2_000, 0.0)], "{clip}");
}

#[test]
fn f0694_a_source_that_joins_brings_what_it_holds() {
    let mut tracks = three();
    tracks[TAKE]["midiFromTracks"] = json!([0]);
    // Somebody else already listens to it, so it is followed all along.
    let other = json!({"type":1,"instrument":{"kind":0},"midiFromTracks":[2]});
    tracks.as_array_mut().unwrap().push(other);
    let mut desk = rolling(tracks);
    desk.sends(START + 10, 2, on(7, 64));
    desk.sends(START + 10, 2, LiveMidiKind::controller(1, 0.5));
    desk.run(1_000).unwrap();
    let track = desk.session.track_id(TAKE).unwrap();
    let sources = [0, 2]
        .map(|index| desk.session.track_id(index).unwrap())
        .to_vec();
    let command = Command::SetTrackMidiSources { track, sources };
    desk.edit(START + 2_000, command);
    desk.sends(START + 3_000, 2, off(7, 64));
    let clip = desk.finish(6_000);
    assert_eq!(edges(&clip), [(2_000, 3_000, 64)], "{clip}");
    assert_eq!(curve(&clip, 1), [(2_000, 0.5)], "{clip}");
}

#[test]
fn f0694_a_changed_effect_chain_ends_notes_and_a_changed_knob_does_not() {
    let mut tracks = three();
    tracks[0]["midiEffects"] = json!([{"kind":2,"bypass":false,"params":[0,1,0]}]);
    let mut desk = rolling(tracks);
    desk.sends(START + 10, 0, on(7, 60));
    desk.run(1_000).unwrap();
    let track = desk.session.track_id(0).unwrap();
    let device = desk.session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let knob = Command::SetDeviceParameter {
        device,
        index: 2,
        value: 12.0,
    };
    desk.edit(START + 2_000, knob);
    desk.sends(START + 2_500, 0, on(8, 62));
    desk.run(2_600).unwrap();
    // The note book of a source starts over when its chain does (MidiFanIn.h).
    let bypass = Command::SetDeviceBypass {
        device,
        bypassed: true,
    };
    desk.edit(START + 3_000, bypass);
    desk.sends(START + 3_500, 0, off(7, 60));
    let clip = desk.finish(6_000);
    assert_eq!(
        edges(&clip),
        [(10, 3_000, 60), (2_500, 3_000, 62)],
        "{clip}"
    );
}

#[test]
fn f0694_one_pitch_sounds_until_the_last_source_and_the_player_let_go() {
    let mut desk = rolling(three());
    // Two sources: the notes end together (RenderMidiAndSynth.cpp:845-900).
    desk.sends(START + 100, 0, clip_note(1, 60, true));
    desk.sends(START + 200, 2, clip_note(1, 60, true));
    desk.sends(START + 300, 0, clip_note(1, 60, false));
    desk.sends(START + 400, 2, clip_note(1, 60, false));
    // The player holds on: the source's note waits for the key (RenderMidiAndSynth.cpp:950).
    desk.sends(START + 1_000, 0, clip_note(2, 62, true));
    desk.plays(1_100, on(1, 62));
    desk.sends(START + 1_200, 0, clip_note(2, 62, false));
    desk.plays(1_300, off(1, 62));
    // The source holds on: the key's note waits, and a new press joins it.
    desk.sends(START + 2_000, 0, clip_note(3, 64, true));
    desk.plays(2_100, on(1, 64));
    desk.plays(2_200, off(1, 64));
    desk.plays(2_300, on(1, 64));
    desk.plays(2_400, off(1, 64));
    desk.sends(START + 2_500, 0, clip_note(3, 64, false));
    let clip = desk.finish(6_000);
    assert_eq!(
        edges(&clip),
        [
            (100, 400, 60),
            (200, 400, 60),
            (1_000, 1_300, 62),
            (1_100, 1_300, 62),
            (2_000, 2_500, 64),
            (2_100, 2_500, 64)
        ],
        "{clip}"
    );
    // Nota keeps no channel for what a source sends, and the player's own stays.
    let channels: Vec<_> = (clip["notes"].as_array().unwrap().iter())
        .map(|note| note["channel"].as_u64().unwrap())
        .collect();
    assert_eq!(channels, [1, 1, 1, 4, 1, 4]);
}

#[test]
fn f0694_the_last_move_of_a_controller_wins_and_any_pedal_holds() {
    let mut desk = rolling(three());
    let move_to = LiveMidiKind::controller;
    desk.sends(START + 100, 0, move_to(1, 0.25));
    desk.sends(START + 200, 2, move_to(1, 0.75));
    desk.plays(300, move_to(1, 0.5));
    desk.plays(400, move_to(1, 0.5));
    for (time, track, value) in [(500, 0, 1.0), (600, 2, 1.0), (700, 0, 0.0), (800, 2, 0.0)] {
        desk.sends(START + time, track, move_to(64, value));
    }
    // A lane plays expression, so the take leaves it alone (RenderLiveMidi.cpp:690).
    desk.sends(START + 900, 0, move_to(11, 0.5));
    desk.plays(950, move_to(11, 0.25));
    let clip = desk.finish(6_000);
    assert_eq!(
        curve(&clip, 1),
        [(100, 0.25), (200, 0.75), (300, 0.5)],
        "{clip}"
    );
    assert_eq!(curve(&clip, 64), [(500, 1.0), (800, 0.0)], "{clip}");
    assert!(curve(&clip, 11).is_empty(), "{clip}");
}

#[test]
fn f0694_a_jump_or_a_stop_ends_everything_that_a_source_sent() {
    // RenderBlockLoop.cpp:429-445 resets the output of the source, with the keys somebody holds.
    let rolling_on = |frame, looped| RoutedMidiKind::Rolling { frame, looped };
    for next in [RoutedMidiKind::Stopped, rolling_on(90_000, 0)] {
        let mut desk = rolling(three());
        desk.sends(START + 100, 0, clip_note(1, 60, true));
        desk.sends(START + 100, 2, on(1, 64));
        desk.sends(START + 100, 0, LiveMidiKind::controller(1, 0.5));
        desk.at(START + 1_000, next);
        desk.at(START + 1_000, RoutedMidiKind::Restarted);
        desk.sends(START + 2_000, 2, off(1, 64));
        let clip = desk.finish(6_000);
        assert_eq!(edges(&clip), [(100, 1_000, 60), (100, 1_000, 64)], "{clip}");
        assert_eq!(curve(&clip, 1), [(100, 0.5), (1_000, 0.0)], "{clip}");
    }
}

#[test]
fn f0694_another_clip_of_a_source_ends_its_live_keys_and_a_loop_wrap_does_not() {
    // RenderMidiAndSynth.cpp:595-617 resets the output of a source whose slot changes.
    let mut desk = rolling(three());
    desk.sends(START + 100, 0, on(1, 60));
    desk.sends(START + 100, 2, on(1, 64));
    let wrap = RoutedMidiKind::Rolling {
        frame: 0,
        looped: 1_000,
    };
    desk.at(START + 1_000, wrap);
    desk.sends(START + 1_000, 0, LiveMidiKind::AllNotesOff);
    desk.sends(START + 2_000, 0, LiveMidiKind::AllNotesOff);
    desk.sends(START + 3_000, 0, off(1, 60));
    desk.sends(START + 3_000, 2, off(1, 64));
    let clip = desk.finish(6_000);
    assert_eq!(edges(&clip), [(100, 2_000, 60), (100, 3_000, 64)], "{clip}");
}

#[test]
fn f0694_a_key_held_through_a_stop_or_a_jump_is_not_in_the_next_take() {
    for jump in [false, true] {
        let mut song = Song::open(pair(json!({}), json!({})));
        song.play();
        song.live(SOURCE, on(1, 60));
        song.steps(20);
        if jump {
            song.app.playback.seek(4.0);
        } else {
            song.app.playback.stop();
        }
        song.steps(4);
        song.record();
        song.steps(4);
        song.live(SOURCE, on(2, 62));
        song.steps(20);
        song.live(SOURCE, off(1, 60));
        song.live(SOURCE, off(2, 62));
        song.steps(4);
        let tracks = song.finish();
        let found = notes(&tracks[TAKE]["midiClips"]);
        let pitches: Vec<_> = found.iter().map(|note| note.2).collect();
        assert_eq!(pitches, [62], "jump {jump}: {found:?}");
    }
}

#[test]
fn f0694_a_take_reports_lost_events_and_outlives_its_output() {
    let mut desk = rolling(three());
    desk.sends(START + 100, 0, clip_note(1, 60, true));
    desk.run(1_000).unwrap();
    let batch = desk.hub.feed(Vec::new(), START + 1_500, 3);
    assert!(batch.lost);
    desk.lanes.receive(&batch);
    let error = desk.lanes.run().unwrap_err();
    assert!(error.contains("incomplete"), "{error}");

    // Without an output the player's own keys are all that is left to wait for.
    let mut desk = rolling(three());
    desk.run(1_000).unwrap();
    assert!(desk.lanes.pending_at(2_000));
    let mut batch = desk.hub.feed(Vec::new(), 0, 0);
    batch.connected = false;
    desk.lanes.receive(&batch);
    assert!(!desk.lanes.pending_at(2_000));
    desk.plays(1_500, on(1, 62));
    desk.plays(1_700, off(1, 62));
    desk.lanes.enter(Some(window(3_000)));
    desk.lanes.run().unwrap();
    assert!(desk.lanes.close(TAKE, 3_000));
    drop(desk.lanes);
    let take = desk.recorder.finish(3_000).unwrap();
    assert_eq!(take.takes().len(), 1);
}
