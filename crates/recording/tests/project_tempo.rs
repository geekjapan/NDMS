// SPDX-License-Identifier: AGPL-3.0-only
// Placement follows Nota ea4778c2 (EngineTransport::setBpm, keepAudioTakeStart). Audio keeps the
// time it was played at. MIDI keeps the beats it was played on.

#[path = "support/journal.rs"]
mod journal;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, MidiMode, MidiRoute, ProjectTempo, Recording, RecordingConfig, Source,
    open_with_manual_tempo, recover,
};
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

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
        for &change in changes {
            assert!(stream.session.project_tempo(GENERATION, change));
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
    };
    for (changes, bpm, length) in [
        (vec![change(START + 48_000, 6., 150., 120.)], 150., 4.),
        (
            vec![
                change(START + 48_000, 6., 150., 120.),
                change(START + 48_000 + 19_200, 7., 60., 150.),
            ],
            60.,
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
            let release = length - 19_200. * bpm / (60. * f64::from(RATE)) - 1.;
            assert_close(number(&clip["notes"][0]["length"]), release);
            let slot = &manifest["tracks"][2]["midiClips"][0];
            assert_close(number(&slot["startBeat"]), 4.);
            if !recording.interrupted() {
                assert_close(number(&clip["lengthBeats"]), length);
                assert_close(number(&slot["lengthBeats"]), length);
                assert_eq!(
                    slot["notes"].as_array().unwrap().len(),
                    length.ceil() as usize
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
        beat: 6.,
        bpm: 150.,
        previous: Some(120.),
        held: false,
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
    for manual in [None, Some(120.)] {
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
        };
        let opening = (start, clock.bpm_at(start));
        let takes = take(root.path(), manual, opening, &[change], end);
        retempo(&mut session, 150.);
        assert_eq!(session.manual_tempo_bpm(), Some(150.));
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
            let release = beat + (38_400. - 19_200.) * 150. / (60. * f64::from(RATE));
            let on = clock.frame_to_beat(START + 24_000, RATE);
            assert_close(number(&clip["notes"][0]["start"]), on - start);
            assert_close(number(&clip["notes"][0]["length"]), release - on);
        }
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
            beat: 6.,
            bpm: 150.,
            previous: Some(120.),
            held: false,
        }
    ));
    let scene = START + 48_000 + 38_400;
    assert!(stream.session.tempo(GENERATION, scene, 8., 90., false));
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
        assert_eq!(points, [(0., 150.), (8., 150.), (8., 90.)]);
        let slot = &manifest["tracks"][2]["midiClips"][0];
        assert_close(number(&slot["startBeat"]), 4.);
        assert_close(number(&slot["lengthBeats"]), 5.);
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
