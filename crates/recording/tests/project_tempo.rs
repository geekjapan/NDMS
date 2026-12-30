// SPDX-License-Identifier: AGPL-3.0-only
// Placement follows Nota ea4778c2 (Transport::setBpm, EngineTransport::setBpm, keepAudioTakeStart
// and foldMidiLane). The playhead keeps its sample through a tempo edit, so its beat moves. Audio
// keeps the time it was played at. MIDI keeps the beats it was played on.

#[path = "support/journal.rs"]
mod journal;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, LaneLead, MidiMode, MidiRoute, ProjectTempo, Recording, RecordingConfig, Source,
    TempoLane, open_with_manual_tempo, recover,
};
use ndms_session::{AutomationBreakpoint, Command, ProjectSession};
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::{Value, json};
use std::sync::Arc;

const GENERATION: u64 = 7;
const RATE: u32 = 48_000;
/// Beat 4 at 120 BPM.
const START: u64 = 96_000;

fn project(lanes: Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120}, "sceneCount": 1,
                "master": {"automation": lanes},
                "tracks": [{"type": 0}, {"type": 1}, {"type": 1, "sessionSlots": [
                    {"scene": 0, "lengthBeats": 1, "notes": [{"pitch": 72, "length": 0.5}]}
                ]}]
            }))
            .unwrap(),
    )
}

fn note(on: bool) -> MidiEvent {
    let (note_id, pitch) = (1, 60);
    MidiEvent {
        frame_offset: 0,
        track: 1,
        role: 0,
        channel: 0,
        kind: if on {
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
    }
}

fn level(frame: u64) -> [f32; 2] {
    [((frame % 1_000) + 1) as f32 / 1_024.; 2]
}

/// Two beats at 120 BPM, then `changes`, then `tail` frames. One note spans the first change.
/// Returns the finished take and the same take recovered after a crash.
fn take(
    root: &std::path::Path,
    manual: Option<f64>,
    opening: (f64, f64),
    changes: &[ProjectTempo],
    end: u64,
) -> [Recording; 2] {
    let run = |finish: bool| {
        let config = RecordingConfig {
            generation: GENERATION,
            sample_rate: RATE,
            start_frame: START,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: vec![AudioRoute {
                track: 0,
                channels: 2,
                source: Source::Internal,
            }],
            midi: vec![MidiRoute {
                track: 1,
                mode: MidiMode::Overdub,
            }],
            session_slots: true,
            audio_queue_frames: 1 << 18,
            event_queue_capacity: 64,
        };
        let (mut stream, recorder) = open_with_manual_tempo(root, config, manual).unwrap();
        let (beat, bpm) = opening;
        assert!(stream.session.tempo(GENERATION, START, beat, bpm, true));
        assert!(stream.session.change(GENERATION, START, 2, Some(0)));
        let pcm = (START..end).map(level).collect::<Vec<_>>();
        assert_eq!(stream.audio[0].push(GENERATION, START, &pcm), pcm.len());
        assert_eq!(
            stream.midi.push(GENERATION, START + 24_000, &[note(true)]),
            1
        );
        for change in changes {
            assert!((stream.session).project_tempo(GENERATION, change.clone()));
        }
        assert_eq!(
            stream.midi.push(GENERATION, end - 19_200, &[note(false)]),
            1
        );
        let directory = recorder.directory().to_owned();
        if finish {
            recorder.finish(end).unwrap()
        } else {
            assert!(recorder.flush());
            drop(recorder);
            journal::recover_after_drop(&directory).unwrap()
        }
    };
    [run(true), run(false)]
}

fn retempo(session: &mut ProjectSession, bpm: f64) {
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm }])
        .unwrap();
}

fn placed(take: &Recording, session: &ProjectSession) -> ProjectDocument {
    take.prepare_for_adoption(session, session.stamp())
        .unwrap()
        .0
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

fn assert_close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
}

#[test]
fn audio_keeps_its_time_and_midi_its_beats_when_the_project_tempo_changes_inside_a_take() {
    let root = tempfile::tempdir().unwrap();
    let end = START + 48_000 + 38_400;
    let change = |frame, beat, bpm, previous| ProjectTempo {
        frame,
        beat,
        bpm,
        previous: Some(previous),
        held: false,
        region: None,
        count_in: None,
        lane: None,
    };
    // Second 3 is beat 6 at 120 BPM and beat 7.5 at 150 BPM. The take ends on second 3.8.
    // At 60 BPM the playhead lands before the note and before the take, on beat 3.4.
    for (changes, bpm, clip_length, note_length, played) in [
        (
            vec![change(START + 48_000, 7.5, 150., 120.)],
            150.,
            5.5,
            3.5,
            5.5,
        ),
        (
            vec![
                change(START + 48_000, 7.5, 150., 120.),
                change(START + 48_000 + 19_200, 3.4, 60., 150.),
            ],
            60.,
            4.5,
            0.1,
            3.4,
        ),
    ] {
        for recording in take(root.path(), None, (4., 120.), &changes, end) {
            let mut session = project(json!([]));
            retempo(&mut session, bpm);
            let document = placed(&recording, &session);
            let manifest = document.manifest();
            assert_eq!(manifest["transport"]["bpm"], bpm);
            assert_eq!(manifest["master"], session.document().manifest()["master"]);

            let audio = &manifest["tracks"][0]["audioClips"];
            assert_eq!(audio.as_array().unwrap().len(), 1);
            assert_close(number(&audio[0]["startBeat"]), 4. * bpm / 120.);
            // The last buffered frames of an interrupted take end at the last observed event.
            let frames = number(&audio[0]["lengthFrames"]) as u64;
            assert_eq!(recording.takes()[0].audio[0].missing_frames, 0);
            if !recording.interrupted() {
                assert_eq!(frames, end - START);
            }
            let path = document
                .resolve_sample(audio[0]["sample"].as_str().unwrap())
                .unwrap();
            let wav = ndms_media::Audio::read(&path).unwrap();
            assert_eq!(wav.frames.len() as u64, frames);
            for (frame, pcm) in (START..).zip(&wav.frames) {
                assert_eq!(*pcm, level(frame), "frame {frame}");
            }

            let clip = &manifest["tracks"][1]["midiClips"][0];
            assert_close(number(&clip["startBeat"]), 4.);
            assert_close(number(&clip["notes"][0]["start"]), 1.);
            assert_close(number(&clip["notes"][0]["length"]), note_length);
            let slot = &manifest["tracks"][2]["midiClips"][0];
            assert_close(number(&slot["startBeat"]), 4.);
            if !recording.interrupted() {
                assert_close(number(&clip["lengthBeats"]), clip_length);
                assert_close(number(&slot["lengthBeats"]), played);
                assert_eq!(
                    slot["notes"].as_array().unwrap().len(),
                    played.ceil() as usize
                );
            }
        }
    }
}

#[test]
fn a_crash_before_the_tempo_was_saved_places_the_take_in_the_old_project() {
    let root = tempfile::tempdir().unwrap();
    let change = ProjectTempo {
        frame: START + 48_000,
        beat: 7.5,
        bpm: 150.,
        previous: Some(120.),
        held: false,
        region: None,
        count_in: None,
        lane: None,
    };
    for take in take(root.path(), None, (4., 120.), &[change], START + 96_000) {
        let session = project(json!([]));
        let document = placed(&take, &session);
        let manifest = document.manifest();
        assert_eq!(manifest["transport"]["bpm"], 120);
        assert_close(
            number(&manifest["tracks"][0]["audioClips"][0]["startBeat"]),
            4.,
        );
        assert_close(
            number(&manifest["tracks"][1]["midiClips"][0]["startBeat"]),
            4.,
        );
    }
}

#[test]
fn a_tempo_held_over_the_lane_leaves_the_audio_start_on_its_beat() {
    let root = tempfile::tempdir().unwrap();
    let lane = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120, "curve": 0}, {"beat": 32, "value": 90, "curve": 0}
    ]}]);
    let end = START + 48_000 + 38_400;
    // The lane falls from 120 to 90 over 32 beats. A take can also open on a held 120.
    // A second edit moves the tempo that the first one holds.
    for (manual, again) in [
        (None, false),
        (None, true),
        (Some(120.), false),
        (Some(120.), true),
    ] {
        let mut session = project(lane.clone());
        if manual.is_some() {
            retempo(&mut session, 100.);
            retempo(&mut session, 120.);
        }
        let clock = session.playback_tempo().unwrap();
        let start = clock.frame_to_beat(START, RATE);
        let beat = clock.frame_to_beat(START + 48_000, RATE);
        let change = ProjectTempo {
            frame: START + 48_000,
            beat,
            bpm: 150.,
            previous: manual,
            held: true,
            region: None,
            count_in: None,
            lane: None,
        };
        let opening = (start, clock.bpm_at(start));
        let mut changes = vec![change];
        let mut release = beat + 19_200. * 150. / (60. * f64::from(RATE));
        if again {
            let next = beat + 0.5;
            changes.push(ProjectTempo {
                frame: START + 48_000 + 9_600,
                beat: next,
                bpm: 100.,
                previous: Some(150.),
                held: true,
                region: None,
                count_in: None,
                lane: None,
            });
            release = next + 9_600. * 100. / (60. * f64::from(RATE));
        }
        let takes = take(root.path(), manual, opening, &changes, end);
        let bpm = changes.last().unwrap().bpm;
        retempo(&mut session, bpm);
        assert_eq!(session.manual_tempo_bpm(), Some(bpm));
        for take in takes {
            let document = placed(&take, &session);
            let manifest = document.manifest();
            assert_eq!(manifest["master"]["automation"], lane);
            assert_close(
                number(&manifest["tracks"][0]["audioClips"][0]["startBeat"]),
                start,
            );
            let clip = &manifest["tracks"][1]["midiClips"][0];
            assert_close(number(&clip["startBeat"]), start);
            let on = clock.frame_to_beat(START + 24_000, RATE);
            assert_close(number(&clip["notes"][0]["start"]), on - start);
            assert_close(number(&clip["notes"][0]["length"]), release - on);
        }
    }
}

/// Write the lane as a hand does during a take, and return the clock that it gives the project.
fn write_lane(session: &mut ProjectSession, points: &[(f64, f64)]) -> Arc<TempoMap> {
    let lane = (points.iter())
        .map(|&(beat, value)| AutomationBreakpoint {
            beat,
            value,
            curve: 0.,
        })
        .collect();
    session.apply_recorded_tempo(session.stamp(), lane).unwrap();
    let points = points.iter().map(|&(beat, bpm)| TempoPoint {
        beat,
        bpm,
        curve: 0.,
    });
    let map = TempoMap::from_points(&points.collect::<Vec<_>>()).unwrap();
    assert_eq!(session.playback_tempo().unwrap(), map);
    Arc::new(map)
}

/// The callback plays the new lane from `frame` on, where its playhead is on `sample`.
fn written(
    frame: u64,
    sample: f64,
    map: &Arc<TempoMap>,
    previous: Option<f64>,
    before: LaneLead,
) -> ProjectTempo {
    let beat = map.beat_at_sample(sample, RATE);
    ProjectTempo {
        frame,
        beat,
        bpm: map.clock_bpm(beat),
        previous,
        held: false,
        region: None,
        count_in: None,
        lane: Some(TempoLane {
            map: Arc::clone(map),
            before,
        }),
    }
}

/// The reference engine, run through its C interface at 120 BPM, writes (b, 120) (b, 90) when a
/// hand sets 90 on beat b of a running take, and its playhead goes on without a jump.
#[test]
fn a_tempo_written_to_the_lane_leaves_the_take_on_one_clock() {
    let root = tempfile::tempdir().unwrap();
    let end = START + 48_000 + 38_400;
    // Second 3 is beat 6 at 120 BPM. The callback plays each new lane some frames after its step.
    // 0.4 seconds at 150 BPM lead to beat 7.
    let first = [(0., 120.), (6., 120.), (6., 150.)];
    let second = [first[0], first[1], first[2], (7., 150.), (7., 60.)];
    for (steps, clip_length) in [(1, 4.), (2, 3.4)] {
        let mut session = project(json!([]));
        let map = write_lane(&mut session, &first);
        let at = START + 48_000 + 480;
        let mut changes = vec![written(
            at,
            at as f64,
            &map,
            Some(120.),
            LaneLead::Fixed(120.),
        )];
        if steps == 2 {
            let next = write_lane(&mut session, &second);
            let at = START + 48_000 + 19_200 + 240;
            changes.push(written(at, at as f64, &next, None, LaneLead::Lane(map)));
        }
        let master = session.document().manifest()["master"].clone();
        for recording in take(root.path(), None, (4., 120.), &changes, end) {
            let document = placed(&recording, &session);
            let manifest = document.manifest();
            assert_eq!(manifest["transport"]["bpm"], 120);
            assert_eq!(manifest["master"], master);

            let audio = &manifest["tracks"][0]["audioClips"];
            assert_eq!(audio.as_array().unwrap().len(), 1);
            assert_close(number(&audio[0]["startBeat"]), 4.);
            let path = document
                .resolve_sample(audio[0]["sample"].as_str().unwrap())
                .unwrap();
            let wav = ndms_media::Audio::read(&path).unwrap();
            assert_eq!(recording.takes()[0].audio[0].missing_frames, 0);
            assert_eq!(audio[0]["lengthFrames"], wav.frames.len());
            for (frame, pcm) in (START..).zip(&wav.frames) {
                assert_eq!(*pcm, level(frame), "frame {frame}");
            }

            let clip = &manifest["tracks"][1]["midiClips"][0];
            assert_close(number(&clip["startBeat"]), 4.);
            assert_close(number(&clip["notes"][0]["start"]), 1.);
            // The key is up on second 3.4, just before the second step plays.
            assert_close(number(&clip["notes"][0]["length"]), 2.);
            let slot = &manifest["tracks"][2]["midiClips"][0];
            assert_close(number(&slot["startBeat"]), 4.);
            if !recording.interrupted() {
                assert_eq!(wav.frames.len() as u64, end - START);
                assert_close(number(&clip["lengthBeats"]), clip_length);
                assert_close(number(&slot["lengthBeats"]), clip_length);
            }
        }
    }
}

#[test]
fn a_lane_that_takes_over_from_a_held_tempo_keeps_the_beat() {
    let root = tempfile::tempdir().unwrap();
    let falling = [(0., 120.), (32., 90.)];
    // The take opens on a held 120, so beat 6 comes after a second. The lane is on 114.375 there.
    let mut session = project(json!([]));
    let lane = write_lane(&mut session, &falling);
    retempo(&mut session, 100.);
    retempo(&mut session, 120.);
    let points = [falling[0], (6., 114.375), (6., 150.), falling[1]];
    let map = write_lane(&mut session, &points);
    assert!(!session.tempo_overridden());
    let at = START + 48_000;
    let sample = map.sample_at(6., RATE);
    assert!((sample - at as f64).abs() > 1_000.);
    let change = written(at, sample, &map, Some(120.), LaneLead::Held(lane));
    let end = at + 38_400;
    for recording in take(root.path(), Some(120.), (4., 120.), &[change], end) {
        let document = placed(&recording, &session);
        let manifest = document.manifest();
        let audio = &manifest["tracks"][0]["audioClips"][0];
        assert_close(number(&audio["startBeat"]), 4.);
        let clip = &manifest["tracks"][1]["midiClips"][0];
        assert_close(number(&clip["startBeat"]), 4.);
        assert_close(number(&clip["notes"][0]["start"]), 1.);
        let release = map.beat_at_sample(sample + 19_200., RATE);
        assert_close(number(&clip["notes"][0]["length"]), release - 5.);
        if !recording.interrupted() {
            let stop = map.beat_at_sample(sample + 38_400., RATE);
            assert_close(number(&clip["lengthBeats"]), stop - 4.);
            let slot = &manifest["tracks"][2]["midiClips"][0];
            assert_close(number(&slot["lengthBeats"]), stop - 4.);
        }
    }
}

/// A scene sets the project's fixed tempo in the reference, which moves the beat of the audio, and
/// the lane that a hand writes starts from it (EngineAutomationWrite.cpp 342).
#[test]
fn a_lane_written_after_another_fixed_tempo_keeps_the_audio_on_its_time() {
    let root = tempfile::tempdir().unwrap();
    let mut session = project(json!([]));
    // Second 3 is beat 3 at 60 BPM.
    let map = write_lane(&mut session, &[(0., 60.), (3., 60.), (3., 150.)]);
    let at = START + 48_000;
    let change = written(at, at as f64, &map, Some(120.), LaneLead::Fixed(60.));
    for recording in take(root.path(), None, (4., 120.), &[change], at + 38_400) {
        let document = placed(&recording, &session);
        let audio = &document.manifest()["tracks"][0]["audioClips"][0];
        assert_close(number(&audio["startBeat"]), 2.);
    }
}

#[test]
fn a_scene_tempo_after_the_edit_still_writes_its_step_from_the_new_project_tempo() {
    let root = tempfile::tempdir().unwrap();
    let config = RecordingConfig {
        generation: GENERATION,
        sample_rate: RATE,
        start_frame: START,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: Vec::new(),
        midi: Vec::new(),
        session_slots: true,
        audio_queue_frames: 0,
        event_queue_capacity: 64,
    };
    let (mut stream, recorder) = open_with_manual_tempo(root.path(), config, None).unwrap();
    assert!(stream.session.tempo(GENERATION, START, 4., 120., true));
    assert!(stream.session.change(GENERATION, START, 2, Some(0)));
    assert!(stream.session.project_tempo(
        GENERATION,
        ProjectTempo {
            frame: START + 48_000,
            beat: 7.5,
            bpm: 150.,
            previous: Some(120.),
            held: false,
            region: None,
            count_in: None,
            lane: None,
        }
    ));
    let scene = START + 48_000 + 38_400;
    assert!(stream.session.tempo(GENERATION, scene, 9.5, 90., false));
    let finished = recorder.finish(scene + 32_000).unwrap();
    for take in [&finished, &recover(finished.directory()).unwrap()] {
        let mut session = project(json!([]));
        retempo(&mut session, 150.);
        let document = placed(take, &session);
        let manifest = document.manifest();
        assert_eq!(manifest["transport"]["bpm"], 150.);
        let points = manifest["master"]["automation"][0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| (number(&point["beat"]), number(&point["value"])))
            .collect::<Vec<_>>();
        assert_eq!(points, [(0., 150.), (9.5, 150.), (9.5, 90.)]);
        let slot = &manifest["tracks"][2]["midiClips"][0];
        assert_close(number(&slot["startBeat"]), 4.);
        assert_close(number(&slot["lengthBeats"]), 6.5);
    }
}

#[test]
fn an_edit_after_a_scene_tempo_returns_the_take_to_the_project_tempo() {
    let config = |midi| RecordingConfig {
        generation: GENERATION,
        sample_rate: RATE,
        start_frame: START,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: Vec::new(),
        midi,
        session_slots: true,
        audio_queue_frames: 0,
        event_queue_capacity: 64,
    };
    for snapshot in [true, false] {
        for moved in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let route = MidiRoute {
                track: 1,
                mode: MidiMode::Overdub,
            };
            let (mut stream, recorder) =
                open_with_manual_tempo(root.path(), config(vec![route]), None).unwrap();
            if snapshot {
                assert!(stream.session.tempo(GENERATION, START, 4., 120., true));
            }
            // One second at 120 BPM, one at the scene's 60 BPM, then the project at 150 BPM.
            let (scene, edit) = (START + 48_000, START + 96_000);
            assert!(stream.session.tempo(GENERATION, scene, 6., 60., false));
            assert!(stream.session.project_tempo(
                GENERATION,
                ProjectTempo {
                    frame: edit,
                    beat: if moved { 10. } else { 8. },
                    bpm: 150.,
                    previous: Some(120.),
                    held: false,
                    region: None,
                    count_in: None,
                    lane: None,
                }
            ));
            for (frame, on) in [(scene, true), (edit, false), (edit + 19_200, true)] {
                assert_eq!(stream.midi.push(GENERATION, frame, &[note(on)]), 1);
            }
            let finished = recorder.finish(edit + 38_400).unwrap();
            let mut session = project(json!([]));
            retempo(&mut session, 150.);
            if !moved {
                // The kept sample is on beat 10 at 150 BPM: reference Transport.h 47-59.
                assert!(matches!(
                    finished.commit(&session, session.stamp(), &root.path().join("bad.nota")),
                    Err(ndms_recording::RecordingError::Data(_))
                ));
                continue;
            }
            for take in [&finished, &recover(finished.directory()).unwrap()] {
                let document = placed(take, &session);
                let manifest = document.manifest();
                assert_eq!(manifest["transport"]["bpm"], 150.);
                assert!(manifest["master"]["automation"][0].is_null());
                let clip = &manifest["tracks"][1]["midiClips"][0];
                let start = number(&clip["startBeat"]);
                let notes = clip["notes"].as_array().unwrap();
                assert_eq!(notes.len(), 2);
                assert_close(start + number(&notes[0]["start"]), 6.);
                assert_close(number(&notes[0]["length"]), 4.);
                assert_close(start + number(&notes[1]["start"]), 11.);
            }
        }
    }
}

/// A key pressure of `value` on the note that `note` presses.
fn bend(value: f32) -> MidiEvent {
    MidiEvent {
        kind: MidiEventKind::Expression {
            note_id: 1,
            pitch: 60,
            dimension: ExpressionDimension::Pressure,
            value,
        },
        ..note(true)
    }
}

fn controller(controller: u8, value: u8) -> MidiEvent {
    MidiEvent {
        kind: MidiEventKind::ControlChange { controller, value },
        ..note(true)
    }
}

#[test]
fn moves_after_a_slower_tempo_start_a_second_range_where_the_playhead_lands() {
    let root = tempfile::tempdir().unwrap();
    // Beats 4 to 8 at 120 BPM, then 60 BPM from beat 4 to 6. The wheel has an automation lane.
    let lanes = json!([{"target": 7, "deviceIndex": -1, "paramIndex": 1, "points": [
        {"beat": 0, "value": 0.25, "curve": 0}, {"beat": 32, "value": 0.25, "curve": 0}
    ]}]);
    let turn = START + 96_000;
    let end = turn + 96_000;
    let config = RecordingConfig {
        generation: GENERATION,
        sample_rate: RATE,
        start_frame: START,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: Vec::new(),
        midi: vec![MidiRoute {
            track: 1,
            mode: MidiMode::Overdub,
        }],
        session_slots: true,
        audio_queue_frames: 0,
        event_queue_capacity: 64,
    };
    let (mut stream, recorder) = open_with_manual_tempo(root.path(), config, None).unwrap();
    for (frame, event) in [
        (START + 24_000, note(true)),
        (START + 36_000, bend(0.5)),
        (START + 72_000, controller(1, 127)),
        (START + 72_000, controller(11, 127)),
        (START + 84_000, controller(1, 64)),
        (START + 84_000, controller(11, 64)),
    ] {
        assert_eq!(stream.midi.push(GENERATION, frame, &[event]), 1);
    }
    assert!(stream.session.project_tempo(
        GENERATION,
        ProjectTempo {
            frame: turn,
            beat: 4.,
            bpm: 60.,
            previous: Some(120.),
            held: false,
            region: None,
            count_in: None,
            lane: None,
        }
    ));
    for (frame, event) in [
        (turn + 24_000, bend(0.25)),
        (turn + 24_000, controller(1, 0)),
        (turn + 24_000, controller(11, 0)),
        (turn + 48_000, note(false)),
    ] {
        assert_eq!(stream.midi.push(GENERATION, frame, &[event]), 1);
    }
    let finished = recorder.finish(end).unwrap();
    for take in [&finished, &recover(finished.directory()).unwrap()] {
        let mut session = project(json!([]));
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"][1]["automation"] = lanes.clone();
        session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
        retempo(&mut session, 60.);
        let document = placed(take, &session);
        let track = &document.manifest()["tracks"][1];
        let clip = &track["midiClips"][0];
        assert_close(number(&clip["startBeat"]), 4.);
        assert_close(number(&clip["lengthBeats"]), 4.);
        // The note starts on beat 5 and is released on beat 5 again.
        assert_close(number(&clip["notes"][0]["start"]), 1.);
        assert_close(number(&clip["notes"][0]["length"]), 0.1);
        let pressure = clip["notes"][0]["mpe"]["pressure"].as_array().unwrap();
        let beats = pressure.iter().step_by(2).map(number).collect::<Vec<_>>();
        assert!(beats.is_sorted(), "{beats:?}");

        // Expression keeps 127 and 64 at beats 7 and 7.5, and gains 64 and 0 at beats 4 and 4.5.
        let run = &clip["controllers"][0];
        assert_eq!(run["ctl"], 11);
        let beats = run["beats"].as_array().unwrap().iter().map(number);
        let values = run["values"].as_array().unwrap().iter().map(number);
        let points = beats.zip(values).collect::<Vec<_>>();
        assert!(points.is_sorted_by(|a, b| a.0 < b.0), "{points:?}");
        for (beat, value) in [(0., 64. / 127.), (0.5, 0.), (3., 1.), (3.5, 64. / 127.)] {
            assert!(
                points
                    .iter()
                    .any(|point| (point.0 - beat).abs() < 1e-9 && (point.1 - value).abs() < 1e-6),
                "no {value} at {beat} in {points:?}"
            );
        }

        let lane = track["automation"][0]["points"].as_array().unwrap();
        let points = (lane.iter())
            .map(|point| (number(&point["beat"]), number(&point["value"])))
            .collect::<Vec<_>>();
        assert!(points.is_sorted_by(|a, b| a.0 <= b.0), "{points:?}");
        for (beat, value) in [(4., 64. / 127.), (4.5, 0.), (7., 1.), (7.5, 64. / 127.)] {
            assert!(
                points
                    .iter()
                    .any(|point| (point.0 - beat).abs() < 1e-9 && (point.1 - value).abs() < 1e-6),
                "no {value} at {beat} in {points:?}"
            );
        }
    }
}

#[test]
fn a_slot_that_was_launched_before_the_take_keeps_its_own_beats_through_a_tempo_edit() {
    // The slot is one beat long. Launched on beat 4.5, it plays 0.5 beats, takes the new tempo
    // for 1.25 more, and the take opens a quarter of the way through its second repeat.
    let root = tempfile::tempdir().unwrap();
    let launch = START + 12_000;
    let edit = launch + 12_000;
    let start = edit + 24_000;
    let config = RecordingConfig {
        generation: GENERATION,
        sample_rate: RATE,
        start_frame: START,
        punch_in: Some(start),
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: Vec::new(),
        midi: Vec::new(),
        session_slots: true,
        audio_queue_frames: 0,
        event_queue_capacity: 64,
    };
    let (mut stream, recorder) = open_with_manual_tempo(root.path(), config, None).unwrap();
    assert!(stream.session.tempo(GENERATION, START, 4., 120., true));
    assert!(stream.session.change(GENERATION, launch, 2, Some(0)));
    assert!(stream.session.project_tempo(
        GENERATION,
        ProjectTempo {
            frame: edit,
            beat: 6.25,
            bpm: 150.,
            previous: Some(120.),
            held: false,
            region: None,
            count_in: None,
            lane: None,
        }
    ));
    let finished = recorder.finish(start + 19_200).unwrap();
    for take in [&finished, &recover(finished.directory()).unwrap()] {
        let mut session = project(json!([]));
        retempo(&mut session, 150.);
        let document = placed(take, &session);
        let slot = &document.manifest()["tracks"][2]["midiClips"][0];
        assert_close(number(&slot["startBeat"]), 7.5);
        assert_close(number(&slot["lengthBeats"]), 1.);
        // The repeat starts 0.25 beats into the clip.
        let notes = slot["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_close(number(&notes[0]["start"]), 0.25);
    }
}

#[test]
fn a_tempo_set_as_the_take_stops_moves_only_the_audio_start() {
    let root = tempfile::tempdir().unwrap();
    let end = START + 72_000;
    let change = ProjectTempo {
        frame: end,
        beat: 7.,
        bpm: 150.,
        previous: Some(120.),
        held: false,
        region: None,
        count_in: None,
        lane: None,
    };
    let [finished, _] = take(root.path(), None, (4., 120.), &[change], end);
    for take in [&finished, &recover(finished.directory()).unwrap()] {
        let mut session = project(json!([]));
        retempo(&mut session, 150.);
        let document = placed(take, &session);
        let manifest = document.manifest();
        let audio = &manifest["tracks"][0]["audioClips"][0];
        assert_close(number(&audio["startBeat"]), 5.);
        assert_eq!(audio["lengthFrames"], 72_000);
        let clip = &manifest["tracks"][1]["midiClips"][0];
        assert_close(number(&clip["startBeat"]), 4.);
        assert_close(number(&clip["lengthBeats"]), 3.);
    }
}
