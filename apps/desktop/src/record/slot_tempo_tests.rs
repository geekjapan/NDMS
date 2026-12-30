// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 applies setBpm while a Session slot records. The playhead keeps its sample
// (core/Transport.h 47-59), a MIDI slot plays on through its own beats, and an audio slot is measured
// at the last tempo (EngineRecordingAudio.cpp 255-281, EngineSessionScenes.cpp 389-414).

use std::cell::RefCell;

use super::live_midi::tests::event;
use super::stepped::SteppedClock;
use super::tapped_tempo_tests::{RATE, bpm, manifest, open, session};
use super::*;
use ndms_media::Audio;
use ndms_recording::CaptureStream;
use ndms_session::SessionTakePlan;
use serde_json::{Value, json};

#[path = "slot_edit_tests.rs"]
mod slot_edit_tests;

const BLOCK: u64 = 512;
const AUDIO: usize = 0;
const MIDI: usize = 1;

thread_local! {
    static INPUTS: RefCell<Vec<CaptureStream>> = const { RefCell::new(Vec::new()) };
}

fn open_input(
    root: &Path,
    origin: Origin,
    session: &ProjectSession,
    settings: &capture::Settings,
    _: Option<u32>,
    target: capture::Target,
) -> Result<(Capture, Option<Vec<ndms_io::OutputMonitor>>), String> {
    let (capture, stream) = Capture::open_synthetic_slot(root, origin, session, settings, target)?;
    INPUTS.with_borrow_mut(|inputs| inputs.push(stream));
    Ok((capture, None))
}

fn level(frame: u64) -> [f32; 2] {
    [((frame % 1_000) + 1) as f32 / 1_024.0; 2]
}

/// A transport and the inputs that run beside it. Input frames never jump with a tempo.
struct Take {
    app: Desktop,
    ctx: Context,
    clock: SteppedClock,
    root: tempfile::TempDir,
    input: u64,
    notes: Vec<(u64, bool)>,
}

impl Take {
    /// Tracks 0 and 1 are armed for audio and MIDI. Launches are quantized to a beat.
    fn new(lengths: Value, lane: Value) -> Self {
        INPUTS.with_borrow_mut(Vec::clear);
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},"sceneCount":1,
                "session":{"launchQuant":1},"master":{"automation":lane},
                "tracks":[
                    {"type":0,"armed":true,"inputFirst":1,"inputWidth":1,
                     "sessionTakeLengths":lengths},
                    {"type":1,"armed":true,"instrument":{"kind":0},"sessionTakeLengths":lengths}
                ]
            }))
            .unwrap();
        let mut app = open(document, &ctx, root.path());
        app.show_welcome = false;
        let clock = SteppedClock::connect(&mut app);
        let mut take = Self {
            app,
            ctx,
            clock,
            root,
            input: 0,
            notes: Vec::new(),
        };
        take.app.playback.play_recording_test_clock();
        take.clock.step();
        take.input = take.app.playback.recording_test_snapshot().position;
        take
    }

    fn tick(&mut self) {
        self.app.recording.wait_for_writers();
        self.app.playback.wait_for_prepared_graph();
        self.tick_now();
    }

    fn tick_now(&mut self) {
        self.poll();
        self.app.drain_session_events();
    }

    fn poll(&mut self) {
        let transport = self.app.recording.holds_transport();
        let workspace = self.app.workspace.as_mut().unwrap();
        self.app.playback.tick(
            &self.ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            1_000.0,
            crate::playback::RecordingActivity {
                transport,
                strata: false,
            },
            |_| {},
        );
        self.app.recording_tick(&self.ctx);
    }

    /// Render a block, and give every input the same span of time.
    fn render(&mut self) {
        self.clock.step();
        let generation = session(&self.app).stamp().generation;
        let start = self.input;
        self.input += BLOCK;
        let block = (start..self.input).map(level).collect::<Vec<_>>();
        INPUTS.with_borrow_mut(|inputs| {
            for stream in inputs {
                for audio in &mut stream.audio {
                    audio.push(generation, start, &block);
                }
                for &(frame, off) in &self.notes {
                    if (start..self.input).contains(&frame) {
                        let mut event = event(0, off);
                        event.track = MIDI;
                        stream.midi.push(generation, frame, &[event]);
                    }
                }
            }
        });
        for capture in self.app.recording.captures_mut() {
            capture.preview_test_clock(self.input);
        }
    }

    fn step(&mut self) {
        self.render();
        self.tick();
    }

    fn run_to(&mut self, frame: u64) {
        while self.input < frame {
            self.step();
        }
    }

    /// Record a track from the next beat, and play until it does. Returns its first frame.
    fn start(&mut self, track: usize) -> u64 {
        let position = self.app.playback.recording_test_snapshot().position;
        let session = session(&self.app);
        let id = session.track_id(track).unwrap();
        let stamp = session.stamp();
        let joins = self.app.recording.slot_take_in_progress();
        let plan = if joins {
            SessionTakePlan::while_playing(session, id, 0, RATE, position)
        } else {
            SessionTakePlan::new(session, id, 0, RATE, position)
        }
        .unwrap();
        if joins {
            self.app.start_slot_join(plan, open_input).unwrap();
        } else {
            (self
                .app
                .start_slot_plan(stamp, plan, None, None, open_input))
            .unwrap();
        }
        while self
            .app
            .recording
            .slot_indicators()
            .any(|(.., pending)| pending)
        {
            self.step();
        }
        plan.start_frame
    }

    fn tap(&mut self, bpm: f64) {
        let start = self.ctx.input(|input| input.time) + 100.0 + self.app.tap_tempo_until;
        self.app.dispatch(Action::TapTempo(start), &self.ctx);
        (self.app).dispatch(Action::TapTempo(start + 60.0 / bpm), &self.ctx);
    }

    /// Tap a tempo that applies at once, and play until the callback has it. Returns the take
    /// frame that it starts at.
    fn retime(&mut self, bpm: f64) -> u64 {
        self.tap(bpm);
        assert_eq!(
            self::bpm(&self.app),
            bpm,
            "the tap waited for the take to end"
        );
        let message = format!("Tap tempo · {bpm:.0} BPM");
        assert_eq!(self.app.notice.as_ref().unwrap().message, message);
        self.tick();
        let edit = self.input;
        self.step();
        assert!(!self.app.recording.awaits_tempo());
        assert_eq!(self.app.playback.recording_test_snapshot().session_bpm, bpm);
        edit
    }

    fn directory(&self, track: usize) -> PathBuf {
        let id = session(&self.app).track_id(track).unwrap();
        let mut takes = self.app.recording.live_slot_takes();
        let take = takes.find(|take| take.plan.track == id).unwrap();
        take.directory().to_owned()
    }

    fn land(&mut self, track: usize) {
        for _ in 0..200 {
            if !slot(&self.app, track).is_null() && self.app.recording.slot_landings.is_empty() {
                return;
            }
            self.step();
        }
        panic!("the slot never landed: {:?}", self.app.recording.message);
    }

    fn stop(&mut self, track: usize) {
        let id = session(&self.app).track_id(track).unwrap();
        (self.app).recording_action(RecordingAction::StopSlot(id), &self.ctx);
        self.land(track);
    }
}

fn slot(app: &Desktop, track: usize) -> &Value {
    &manifest(app)["tracks"][track]["sessionSlots"][0]
}

fn heard(app: &Desktop) -> Vec<[f32; 2]> {
    samples(app, AUDIO)
}

fn samples(app: &Desktop, track: usize) -> Vec<[f32; 2]> {
    let sample = slot(app, track)["audio"]["sample"].as_str().unwrap();
    let sample = session(app).document().resolve_sample(sample).unwrap();
    Audio::read(&sample).unwrap().frames
}

fn journal(directory: &Path) -> Vec<(u64, f64, f64)> {
    let events = std::fs::read_to_string(directory.join("events.jsonl")).unwrap();
    (events.lines())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|event| {
            let edit = event.get("ProjectTempo")?;
            Some((
                edit["frame"].as_u64()?,
                edit["beat"].as_f64()?,
                edit["bpm"].as_f64()?,
            ))
        })
        .collect()
}

#[track_caller]
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-3, "{actual} != {expected}");
}

fn beats(frames: u64, bpm: f64) -> f64 {
    frames as f64 * bpm / (60.0 * f64::from(RATE))
}

#[test]
fn f0140_a_tap_during_an_audio_slot_take_keeps_every_frame_and_measures_it_at_the_new_tempo() {
    for (lane, held) in [
        (json!([]), false),
        (
            json!([{"target":6,"points":[{"beat":0,"value":120,"curve":0}]}]),
            true,
        ),
    ] {
        let mut take = Take::new(json!([]), lane);
        let original = manifest(&take.app).clone();
        let start = take.start(AUDIO);
        let directory = take.directory(AUDIO);
        take.run_to(start + 48_000);
        let first = take.retime(150.0);
        assert_eq!(session(&take.app).tempo_overridden(), held);
        take.run_to(first + 24_000);
        let second = take.retime(100.0);
        take.run_to(second + 40_000);
        let end = take.input;
        take.stop(AUDIO);

        let edits = journal(&directory);
        let rows = edits
            .iter()
            .map(|edit| (edit.0, edit.2))
            .collect::<Vec<_>>();
        assert_eq!(rows, [(first, 150.0), (second, 100.0)]);
        if held {
            close(edits[0].1, beats(first, 120.0));
            close(edits[1].1 - edits[0].1, beats(second - first, 150.0));
        } else {
            close(edits[0].1, beats(first, 150.0));
            close(edits[1].1, beats(second, 100.0));
        }
        let frames = heard(&take.app);
        assert_eq!(frames.len() as u64, end - start);
        let lost = (start..end)
            .zip(&frames)
            .find(|(i, frame)| **frame != level(*i));
        assert_eq!(lost, None);
        let length = slot(&take.app, AUDIO)["lengthBeats"].as_f64().unwrap();
        assert_eq!(length, beats(end - start, 100.0).round());

        let landed = manifest(&take.app).clone();
        for bpm in [100.0, 150.0, 120.0] {
            take.app.dispatch(Action::Undo, &take.ctx);
            assert!(slot(&take.app, AUDIO).is_null());
            assert_eq!(self::bpm(&take.app), bpm);
        }
        assert_eq!(manifest(&take.app), &original);
        for _ in 0..3 {
            take.app.dispatch(Action::Redo, &take.ctx);
        }
        assert_eq!(manifest(&take.app), &landed);
        let path = take.root.path().join("landed.nota");
        assert!(take.app.save_to(&take.ctx, &path, false));
        let saved = ProjectDocument::open(&path).unwrap();
        let row = &saved.manifest()["tracks"][AUDIO]["sessionSlots"][0];
        assert_eq!(row["lengthBeats"], length);
    }
}

#[test]
fn f0140_a_tap_during_a_midi_slot_take_keeps_the_notes_on_the_beats_that_the_slot_played() {
    let mut take = Take::new(json!([]), json!([]));
    let start = take.start(MIDI);
    take.notes = vec![(start + 24_000, false), (start + 48_000 + 4_800, true)];
    take.run_to(start + 48_000);
    let edit = take.retime(60.0);
    take.run_to(start + 72_000);
    // Two beats before the edit, then a slower half beat.
    let played = beats(edit - start, 120.0) + beats(take.input - edit, 60.0);
    let length = beats(edit - start, 120.0) + beats(start + 52_800 - edit, 60.0) - 1.0;
    // The key is down until the journal thread has seen its release.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let note = loop {
        let previews = take.app.recording.midi_takes(session(&take.app));
        let note = previews
            .first()
            .and_then(|take| take.note_spans().first().copied());
        if let Some(note) = note.filter(|note| note.1 < played) {
            break note;
        }
        assert!(std::time::Instant::now() < deadline, "{note:?}");
        std::thread::sleep(Duration::from_millis(1));
    };
    close(note.0, 1.0);
    close(note.1, 1.0 + length);
    let mut view = ndms_mcp::SessionRuntimeView {
        stamp: session(&take.app).stamp(),
        position_beats: 0.0,
        active_slots: vec![],
    };
    (take.app.recording).share_slot_capture(session(&take.app), &mut view);
    close(view.active_slots[0].position_beats, played);
    take.stop(MIDI);
    let landed = slot(&take.app, MIDI);
    assert_eq!(landed["lengthBeats"], played.round());
    let notes = landed["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    close(notes[0]["start"].as_f64().unwrap(), 1.0);
    close(notes[0]["length"].as_f64().unwrap(), length);
}

#[test]
fn f0140_a_fixed_slot_length_ends_where_the_new_tempo_puts_it() {
    let bar = json!([{"scene":0,"mode":2,"bars":1,"beats":0}]);
    for tempo in [150.0, 60.0] {
        for track in [AUDIO, MIDI] {
            let mut take = Take::new(bar.clone(), json!([]));
            let start = take.start(track);
            let directory = take.directory(track);
            take.notes = vec![(start + 4_800, false), (start + 9_600, true)];
            take.run_to(start + 48_000);
            let edit = take.retime(tempo);
            let beat = 60.0 * f64::from(RATE) / tempo;
            let end = if track == AUDIO {
                // The playhead reaches the fourth beat after the one that the take began on.
                ((beats(start, 120.0) + 4.0) * beat).round() as u64
            } else {
                edit + ((4.0 - beats(edit - start, 120.0)) * beat).round() as u64
            };
            take.run_to(end + 4 * BLOCK);
            take.land(track);
            assert_eq!(slot(&take.app, track)["lengthBeats"], 4.0);
            assert!(take.app.playback.playing);
            let recording = ndms_recording::recover(&directory).unwrap();
            assert_eq!(recording.takes()[0].frame_count, end - start, "{tempo}");
            if track == AUDIO {
                let frames = heard(&take.app);
                assert_eq!(frames.len() as u64, end - start);
                assert!(
                    (start..end)
                        .zip(&frames)
                        .all(|(i, frame)| *frame == level(i))
                );
            }
        }
    }
}

#[test]
fn f0140_a_slot_that_reaches_its_length_before_the_new_tempo_plays_keeps_its_end() {
    let bar = json!([{"scene":0,"mode":2,"bars":1,"beats":0}]);
    let mut take = Take::new(bar, json!([]));
    let start = take.start(AUDIO);
    take.run_to(start + 48_000);
    take.tap(150.0);
    assert_eq!(bpm(&take.app), 150.0);
    // The new graph is late.
    while take.input < start + 96_000 + 4 * BLOCK {
        take.render();
        take.app.recording_tick(&take.ctx);
        take.app.drain_session_events();
    }
    take.land(AUDIO);
    assert_eq!(slot(&take.app, AUDIO)["lengthBeats"], 4.0);
    assert_eq!(heard(&take.app).len(), 96_000);
}

#[test]
fn f0140_a_tap_reaches_every_slot_that_records() {
    let lane = json!([{"target":6,"points":[{"beat":0,"value":120,"curve":0}]}]);
    every_slot_follows(json!([]), 150.0);
    // The slower tempo keeps the beat, so the playhead's sample jumps ahead of the other slot.
    every_slot_follows(lane, 60.0);
}

fn every_slot_follows(lane: Value, tempo: f64) {
    let mut take = Take::new(json!([]), lane);
    let original = manifest(&take.app).clone();
    let first = take.start(AUDIO);
    let second = take.start(MIDI);
    take.notes = vec![(second + 4_800, false), (second + 48_000, true)];
    take.run_to(second + 24_000);
    let edit = take.retime(tempo);
    take.run_to(edit + 38_400);
    let end = take.input;
    take.stop(AUDIO);
    assert_eq!(heard(&take.app).len() as u64, end - first);
    assert!(slot(&take.app, MIDI).is_null());

    // The other slot records on through a second tempo, which is an undo step between them.
    let again = take.retime(100.0);
    take.run_to(again + 28_800);
    let played =
        beats(edit - second, 120.0) + beats(again - edit, tempo) + beats(take.input - again, 100.0);
    take.stop(MIDI);
    let landed = slot(&take.app, MIDI);
    assert_eq!(landed["lengthBeats"], played.round());
    close(landed["notes"][0]["start"].as_f64().unwrap(), 0.2);
    let length = beats(edit - second - 4_800, 120.0) + beats(second + 48_000 - edit, tempo);
    close(landed["notes"][0]["length"].as_f64().unwrap(), length);
    for (slots, bpm) in [(1, 100.0), (1, tempo), (0, tempo), (0, 120.0)] {
        take.app.dispatch(Action::Undo, &take.ctx);
        let count = [AUDIO, MIDI]
            .iter()
            .filter(|&&t| !slot(&take.app, t).is_null());
        assert_eq!((count.count(), self::bpm(&take.app)), (slots, bpm));
    }
    assert_eq!(manifest(&take.app), &original);
}

#[test]
fn f0140_a_tap_before_a_slot_starts_or_near_its_end_waits_for_the_landing() {
    let bar = json!([{"scene":0,"mode":2,"bars":1,"beats":0}]);
    let mut take = Take::new(bar, json!([]));
    let start = take.start(AUDIO);
    take.run_to(start + 96_000 - 2_400);
    take.tap(150.0);
    assert_eq!(bpm(&take.app), 120.0);
    assert_eq!(
        take.app.notice.as_ref().unwrap().message,
        "Tap tempo · 150 BPM · Applies after recording"
    );
    take.land(AUDIO);
    assert_eq!(heard(&take.app).len(), 96_000);
    assert_eq!(slot(&take.app, AUDIO)["lengthBeats"], 4.0);
    for _ in 0..200 {
        if bpm(&take.app) == 150.0 {
            return;
        }
        take.step();
    }
    panic!("the tempo never applied: {:?}", take.app.recording.message);
}

#[test]
fn f0140_a_new_tempo_that_plays_right_after_the_recorder_looked_is_still_recorded() {
    let mut take = Take::new(json!([]), json!([]));
    let start = take.start(MIDI);
    let directory = take.directory(MIDI);
    take.run_to(start + 24_000);
    take.tap(150.0);
    take.app.playback.wait_for_prepared_graph();
    take.poll();
    let edit = take.input;
    take.render();
    // The window reads whatever no take needs at the end of each frame.
    take.app.drain_session_events();
    assert!(take.app.recording.awaits_tempo());
    take.step();
    assert!(!take.app.recording.awaits_tempo());
    take.run_to(edit + 19_200);
    let played = beats(edit - start, 120.0) + beats(take.input - edit, 150.0);
    take.notes = vec![(take.input, false), (take.input + 2_400, true)];
    take.run_to(take.input + 14_400);
    take.stop(MIDI);
    assert_eq!(journal(&directory).len(), 1);
    let note = &slot(&take.app, MIDI)["notes"][0];
    close(note["start"].as_f64().unwrap(), played);
}
