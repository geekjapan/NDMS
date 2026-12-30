// SPDX-License-Identifier: AGPL-3.0-only
// A Session slot take follows Nota ea4778c2 through setBpm. MIDI keeps the beats that the slot's
// own counter played (EngineRecordingMidi.cpp cutGrowingLane, SessionPlayer.cpp recordedBeats).
// Audio takes its length from its frames at the last tempo (EngineRecordingAudio.cpp 255-281). A
// fixed length ends on the slot's counter for MIDI and on the playhead's beat for audio
// (EngineSessionScenes.cpp 389-414).

#[path = "support/journal.rs"]
mod journal;

use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, MidiMode, MidiRoute, ProjectTempo, Recording, RecordingConfig, SlotTempo, Source,
    open,
};
use ndms_session::{Command, ProjectSession, SessionTakePlan};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
/// Beat 4 at 120 BPM.
const START: u64 = 96_000;
/// Two beats into the take.
const EDIT: u64 = START + 48_000;
/// A beat at 150 BPM.
const FAST: u64 = 19_200;

const AUDIO: u8 = 0;
const MIDI: u8 = 1;

fn project(kind: u8, lengths: Value, lane: Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120}, "sceneCount": 1,
                "master": {"automation": lane},
                "session": {"launchQuant": 1},
                "tracks": [{
                    "type": kind, "armed": true, "sessionTakeLengths": lengths,
                    "automation": [{"target": 7, "paramIndex": 1, "points": []}]
                }]
            }))
            .unwrap(),
    )
}

fn fixed(bars: u32) -> Value {
    json!([{"scene": 0, "mode": 2, "bars": bars, "beats": 0}])
}

fn tempo_lane() -> Value {
    json!([{"target": 6, "points": [{"beat": 0, "value": 120, "curve": 0}]}])
}

fn plan(session: &ProjectSession) -> SessionTakePlan {
    let track = session.track_id(0).unwrap();
    let plan = SessionTakePlan::new(session, track, 0, RATE, START).unwrap();
    assert_eq!((plan.start_frame, plan.start_beat), (START, 4.0));
    plan
}

/// The playhead keeps its sample, so its beat moves with the tempo.
fn flat(frame: u64, previous: f64, bpm: f64) -> ProjectTempo {
    ProjectTempo {
        frame,
        beat: frame as f64 * bpm / (60.0 * f64::from(RATE)),
        bpm,
        previous: Some(previous),
        held: false,
        region: None,
        count_in: None,
        lane: None,
    }
}

fn event(frame_offset: u64, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset: u32::try_from(frame_offset).unwrap(),
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn note(frame: u64, on: bool) -> MidiEvent {
    let (note_id, pitch) = (1, 60);
    event(
        frame,
        if on {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.75,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            }
        },
    )
}

fn level(frame: u64) -> [f32; 2] {
    [((frame % 1_000) + 1) as f32 / 1_024.0; 2]
}

/// Record `plan` to `end` through `changes`, then finish it or recover it after a crash. The
/// recorder starts with the end that the plan had at the opening tempo.
fn record(
    root: &std::path::Path,
    plan: &SessionTakePlan,
    changes: &[ProjectTempo],
    events: &[MidiEvent],
    end: u64,
    crash: bool,
) -> Recording {
    let audio = plan.kind == ndms_session::SessionTakeKind::Audio;
    let config = RecordingConfig {
        generation: plan.stamp.generation,
        sample_rate: RATE,
        start_frame: plan.capture_frame,
        punch_in: Some(plan.start_frame),
        punch_out: plan.stop_frame,
        loop_frames: None,
        project_loop: None,
        audio: (audio.then_some(AudioRoute {
            track: 0,
            channels: 1,
            source: Source::Internal,
        }))
        .into_iter()
        .collect(),
        midi: ((!audio).then_some(MidiRoute {
            track: 0,
            mode: MidiMode::Overdub,
        }))
        .into_iter()
        .collect(),
        session_slots: false,
        audio_queue_frames: 1 << 19,
        event_queue_capacity: 256,
    };
    let (mut stream, mut recorder) = open(root, config).unwrap();
    recorder.open_end();
    for change in changes {
        recorder.project_tempo(change.clone()).unwrap();
    }
    let generation = plan.stamp.generation;
    if audio {
        let frames = (START..end).map(level).collect::<Vec<_>>();
        let kept = stream.audio[0].push(generation, START, &frames);
        assert_eq!(kept, frames.len(), "the old end cut the take");
    } else {
        assert_eq!(stream.midi.push(generation, START, events), events.len());
    }
    assert!(recorder.flush());
    if crash {
        drop(stream);
        let directory = recorder.directory().to_owned();
        drop(recorder);
        journal::recover_after_drop(&directory).unwrap()
    } else {
        recorder.finish(end).unwrap()
    }
}

/// The session after `changes`, and the plan that its take lands with.
fn edit(session: &mut ProjectSession, plan: &mut SessionTakePlan, changes: &[ProjectTempo]) {
    let mut clock = SlotTempo::new(session.playback_tempo().unwrap(), RATE);
    for change in changes {
        let command = Command::SetTempo { bpm: change.bpm };
        plan.stamp = session.apply_manual(session.stamp(), &[command]).unwrap();
        clock.edit(change.clone());
    }
    plan.stop_frame = clock.stop_frame(plan);
}

fn slot(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["sessionSlots"][0]
}

fn close(actual: &Value, expected: f64) {
    let actual = actual.as_f64().unwrap();
    assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
}

#[test]
fn an_open_midi_slot_keeps_its_own_beats_and_an_audio_slot_its_frames() {
    // Two beats at 120 BPM and 2.1 at 150 BPM.
    let end = EDIT + 2 * FAST + 1_920;
    for (kind, length) in [(MIDI, 4.0), (AUDIO, 5.0)] {
        let mut session = project(kind, json!([]), json!([]));
        let original = session.document().manifest().clone();
        let mut plan = plan(&session);
        let changes = [flat(EDIT, 120.0, 150.0)];
        // One beat before the edit to one beat after it.
        let events = [note(24_000, true), note(48_000 + FAST, false)];
        let root = tempfile::tempdir().unwrap();
        let recording = record(root.path(), &plan, &changes, &events, end, false);
        edit(&mut session, &mut plan, &changes);
        let edited = session.document().manifest().clone();
        assert_eq!(plan.stop_frame, None);
        let (stamp, _) = recording.commit_session_slot(&mut session, &plan).unwrap();
        close(&slot(&session)["lengthBeats"], length);
        if kind == MIDI {
            let notes = slot(&session)["notes"].as_array().unwrap();
            assert_eq!(notes.len(), 1);
            close(&notes[0]["start"], 1.0);
            close(&notes[0]["length"], 2.0);
        } else {
            let sample = slot(&session)["audio"]["sample"].as_str().unwrap();
            let audio = Audio::read(std::path::Path::new(sample)).unwrap();
            assert_eq!(audio.frames.len() as u64, end - START);
            assert!((START..end).zip(&audio.frames).all(|(i, f)| *f == level(i)));
        }
        session.undo(stamp).unwrap();
        assert_eq!(session.document().manifest(), &edited);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
    }
}

#[test]
fn a_fixed_length_ends_on_the_slots_counter_for_midi_and_on_the_playhead_for_audio() {
    let end = |kind, changes: &[ProjectTempo], lane: Value| {
        let mut session = project(kind, fixed(1), lane);
        let mut plan = plan(&session);
        assert_eq!(plan.stop_frame, Some(START + 96_000));
        edit(&mut session, &mut plan, changes);
        plan.stop_frame.unwrap()
    };
    let faster = [flat(EDIT, 120.0, 150.0)];
    assert_eq!(end(MIDI, &faster, json!([])), EDIT + 2 * FAST);
    assert_eq!(end(AUDIO, &faster, json!([])), 8 * FAST);
    let slower = [flat(EDIT, 120.0, 60.0)];
    assert_eq!(end(MIDI, &slower, json!([])), EDIT + 2 * 48_000);
    assert_eq!(end(AUDIO, &slower, json!([])), 8 * 48_000);
    // The playhead jumps past beat 8, so the audio slot ends with the edit.
    let jump = [flat(EDIT, 120.0, 300.0)];
    assert_eq!(end(MIDI, &jump, json!([])), EDIT + 2 * 9_600);
    assert_eq!(end(AUDIO, &jump, json!([])), EDIT);
    // Two edits: 2 beats at 120, 1 at 150, 1 at 60.
    let twice = [flat(EDIT, 120.0, 150.0), flat(EDIT + FAST, 150.0, 60.0)];
    assert_eq!(end(MIDI, &twice, json!([])), EDIT + FAST + 48_000);
    assert_eq!(end(AUDIO, &twice, json!([])), 8 * 48_000);
    // A tempo held over the lane keeps the playhead's beat, so both end together.
    let held = [ProjectTempo {
        beat: 6.0,
        previous: None,
        held: true,
        ..flat(EDIT, 120.0, 150.0)
    }];
    for kind in [MIDI, AUDIO] {
        assert_eq!(end(kind, &held, tempo_lane()), EDIT + 2 * FAST);
    }
}

#[test]
fn a_slower_tempo_records_past_the_end_that_the_slot_started_with() {
    for crash in [false, true] {
        for (kind, stop) in [(MIDI, EDIT + 2 * 48_000), (AUDIO, 8 * 48_000)] {
            let mut session = project(kind, fixed(1), json!([]));
            let mut plan = plan(&session);
            let changes = [flat(EDIT, 120.0, 60.0)];
            // Released half a beat before the new end, which is after the old one.
            let release = 48_000 + 72_000;
            let events = [note(0, true), note(release, false), note(144_000 - 1, true)];
            let root = tempfile::tempdir().unwrap();
            let recording = record(root.path(), &plan, &changes, &events, stop, crash);
            edit(&mut session, &mut plan, &changes);
            assert_eq!(plan.stop_frame, Some(stop));
            assert_eq!(recording.takes()[0].frame_count, stop - START, "{crash}");
            recording.commit_session_slot(&mut session, &plan).unwrap();
            close(&slot(&session)["lengthBeats"], 4.0);
            if kind == MIDI {
                let notes = slot(&session)["notes"].as_array().unwrap();
                assert_eq!(notes.len(), 2);
                close(&notes[0]["start"], 0.0);
                close(&notes[0]["length"], 3.5);
            }
        }
    }
}

#[test]
fn a_hand_stopped_slot_of_its_own_length_is_cut_by_the_beats_that_it_played() {
    // 2 beats at 120 BPM and 1.1 at 150 BPM of an 8-beat slot.
    let end = EDIT + FAST + 1_920;
    for (kind, length) in [(MIDI, 3.0), (AUDIO, 4.0)] {
        let mut session = project(kind, fixed(2), json!([]));
        let mut plan = plan(&session);
        let changes = [flat(EDIT, 120.0, 150.0)];
        let root = tempfile::tempdir().unwrap();
        let events = [note(0, true), note(9_600, false)];
        let recording = record(root.path(), &plan, &changes, &events, end, false);
        edit(&mut session, &mut plan, &changes);
        recording.commit_session_slot(&mut session, &plan).unwrap();
        close(&slot(&session)["lengthBeats"], length);
    }
}

#[test]
fn a_tempo_held_over_the_lane_lands_like_the_flat_one() {
    let end = EDIT + 2 * FAST + 1_920;
    for (kind, length) in [(MIDI, 4.0), (AUDIO, 5.0)] {
        let mut session = project(kind, json!([]), tempo_lane());
        let mut plan = plan(&session);
        let changes = [ProjectTempo {
            beat: 6.0,
            previous: None,
            held: true,
            ..flat(EDIT, 120.0, 150.0)
        }];
        let events = [note(24_000, true), note(48_000 + FAST, false)];
        let root = tempfile::tempdir().unwrap();
        let recording = record(root.path(), &plan, &changes, &events, end, false);
        edit(&mut session, &mut plan, &changes);
        recording.commit_session_slot(&mut session, &plan).unwrap();
        close(&slot(&session)["lengthBeats"], length);
        if kind == MIDI {
            close(&slot(&session)["notes"][0]["start"], 1.0);
            close(&slot(&session)["notes"][0]["length"], 2.0);
        }
    }
}

#[test]
fn controller_automation_lands_where_the_playhead_was() {
    let mut session = project(MIDI, json!([]), json!([]));
    let mut plan = plan(&session);
    let changes = [flat(EDIT, 120.0, 150.0)];
    let turn = |value| MidiEventKind::ControlChange {
        controller: 1,
        value,
    };
    let events = [
        note(0, true),
        event(24_000, turn(127)),
        event(48_000 + FAST, turn(0)),
        note(48_000 + FAST, false),
    ];
    let root = tempfile::tempdir().unwrap();
    let end = EDIT + 2 * FAST;
    let recording = record(root.path(), &plan, &changes, &events, end, false);
    edit(&mut session, &mut plan, &changes);
    recording.commit_session_slot(&mut session, &plan).unwrap();
    let points = session.document().manifest()["tracks"][0]["automation"][0]["points"]
        .as_array()
        .unwrap();
    let at = |beat: f64| {
        (points.iter()).any(|point| (point["beat"].as_f64().unwrap() - beat).abs() < 1e-3)
    };
    // Beat 5 at 120 BPM, then frame 163,200 at 150 BPM.
    assert!(at(5.0) && at(8.5), "{points:?}");
}

#[test]
fn an_unedited_slot_keeps_the_length_of_its_tempo_map() {
    let session = project(MIDI, json!([]), json!([]));
    let plan = plan(&session);
    let map = TempoMap::constant(120.0).unwrap();
    let clock = SlotTempo::new(map.clone(), RATE);
    for stop in [START, START + 1, START + 60_000, START + 250_000] {
        assert_eq!(clock.length(&plan, stop), plan.clip_length(&map, stop));
    }
    assert_eq!(clock.stop_frame(&plan), plan.stop_frame);
}
