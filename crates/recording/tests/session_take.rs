// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_recording::{AudioRoute, MidiMode, MidiRoute, RecordingConfig, Source, open};
use ndms_session::{ProjectSession, SessionTakeFollow, SessionTakeKind, SessionTakePlan};
use ndms_transport::TempoMap;
use serde_json::json;

const RATE: u32 = 48_000;
const BEFORE: u64 = 95_900;
const START: u64 = 96_000;

fn project(kind: u8) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "sceneCount": 2,
                "session": {"launchQuant": 4, "recordLength": 0.125},
                "tracks": [{
                    "type": kind, "armed": true,
                    "sessionLandingRules": [{"scene":0,"action":2,"targetScene":1,"quantBeats":8}]
                }]
            }))
            .unwrap(),
    )
}

fn configuration(plan: &SessionTakePlan) -> RecordingConfig {
    RecordingConfig {
        generation: plan.stamp.generation,
        sample_rate: plan.rate,
        start_frame: plan.capture_frame,
        punch_in: Some(plan.start_frame),
        punch_out: plan.stop_frame,
        loop_frames: None,
        project_loop: None,
        audio: Vec::new(),
        midi: Vec::new(),
        session_slots: false,
        audio_queue_frames: 8_192,
        event_queue_capacity: 64,
    }
}

#[test]
fn audio_slot_keeps_only_the_quantized_take_and_is_undoable() {
    let mut session = project(0);
    let original = session.document().manifest().clone();
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    assert_eq!(plan.kind, SessionTakeKind::Audio);
    assert_eq!(plan.start_frame, START);
    assert_eq!(plan.stop_frame, Some(START + 3_000));
    let mut config = configuration(&plan);
    config.audio.push(AudioRoute {
        track: 0,
        channels: 2,
        source: Source::Internal,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    let frames = 3_200;
    assert_eq!(
        stream.audio[0].push_frames(plan.stamp.generation, BEFORE, frames, |index| {
            if !(100..3_100).contains(&index) {
                [0.75; 2]
            } else {
                [0.25, -0.25]
            }
        }),
        3_000
    );
    let recording = recorder.finish(START + 3_100).unwrap();
    let (stamp, follow) = recording.commit_session_slot(&mut session, &plan).unwrap();
    assert_eq!(stamp.revision, plan.stamp.revision + 1);
    assert_eq!(
        follow,
        Some(SessionTakeFollow {
            scene: 1,
            quantum: Some(8.0)
        })
    );
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["lengthBeats"], 0.125);
    let file = session
        .document()
        .resolve_sample(slot["audio"]["sample"].as_str().unwrap())
        .unwrap();
    let audio = Audio::read(&file).unwrap();
    assert_eq!(audio.frames.len(), 3_000);
    assert!(audio.frames.iter().all(|frame| *frame == [0.25, -0.25]));

    let destination = directory.path().join("saved.nota");
    ndms_storage::save_as(session.document(), &destination).unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    let saved = &reopened.manifest()["tracks"][0]["sessionSlots"][0]["audio"]["sample"];
    let saved = reopened.resolve_sample(saved.as_str().unwrap()).unwrap();
    assert_eq!(Audio::read(&saved).unwrap().frames, audio.frames);

    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    assert!(recording.commit_session_slot(&mut session, &plan).is_err());
    assert!(file.exists());
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn midi_slot_discards_pre_boundary_notes_and_undoes_in_one_step() {
    let mut session = project(1);
    let original = session.document().manifest().clone();
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    let events = [
        (0, 63, true),
        (80, 63, false),
        (132, 60, true),
        (612, 60, false),
    ]
    .map(|(frame_offset, pitch, down)| MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind: if down {
            MidiEventKind::NoteOn {
                pitch,
                note_id: u64::from(pitch),
                velocity: ndms_midi::normalized_velocity(100),
            }
        } else {
            MidiEventKind::NoteOff {
                pitch,
                note_id: u64::from(pitch),
                velocity: 0,
            }
        },
    });
    assert_eq!(stream.midi.push(plan.stamp.generation, BEFORE, &events), 2);
    let recording = recorder.finish(START + 3_000).unwrap();
    let (stamp, follow) = recording.commit_session_slot(&mut session, &plan).unwrap();
    let notes = session.document().manifest()["tracks"][0]["sessionSlots"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 60);
    assert!((notes[0]["start"].as_f64().unwrap() - 32.0 / 24_000.0).abs() < 1e-12);
    assert!((notes[0]["length"].as_f64().unwrap() - 480.0 / 24_000.0).abs() < 1e-12);
    assert!(follow.is_some());
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn stop_before_the_boundary_leaves_the_project_and_history_intact() {
    let mut session = project(0);
    let original = session.document().manifest().clone();
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    let mut config = configuration(&plan);
    config.audio.push(AudioRoute {
        track: 0,
        channels: 2,
        source: Source::Internal,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    assert_eq!(
        stream.audio[0].push(plan.stamp.generation, BEFORE, &[[0.5; 2]; 64]),
        0
    );
    let recording = recorder.finish(BEFORE + 64).unwrap();
    assert!(recording.commit_session_slot(&mut session, &plan).is_err());
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.stamp(), plan.stamp);
    assert!(!session.can_undo());
}

#[test]
fn fixed_slot_length_uses_current_meter_and_overrides_global_length() {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "sceneCount":2,
        "transport":{"bpm":120,"timeSigNumerator":7,"timeSigDenominator":8},
        "session":{"launchQuant":4,"recordLength":8},
        "tracks":[{"type":1,"armed":true,"sessionTakeLengths":[{"scene":0,"mode":2,"bars":2,"beats":1}]}]
    })).unwrap();
    let session = ProjectSession::new(document);
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    assert_eq!(plan.start_frame, START);
    assert_eq!(plan.stop_frame, Some(START + 15 * 24_000));
    let tempo = TempoMap::from_manifest(session.document().manifest()).unwrap();
    assert_eq!(plan.clip_length(&tempo, START + 15 * 24_000), Some(15.0));
    assert_eq!(plan.clip_length(&tempo, START + 9 * 24_000), Some(8.0));
}

#[test]
fn manual_tempo_is_used_for_session_quantization_and_note_placement() {
    let base = project(1);
    let mut manifest = base.document().manifest().clone();
    let lane = json!({"target":6,"points":[{"beat":0.0,"value":120.0}]});
    manifest["master"]["automation"] = json!([lane]);
    let mut session = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    session
        .apply_manual(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 180.0 }],
        )
        .unwrap();
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, 63_900).unwrap();
    assert_eq!((plan.start_frame, plan.stop_frame), (64_000, Some(66_000)));
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut capture, recorder) = ndms_recording::open_with_manual_tempo(
        directory.path(),
        config,
        session.manual_tempo_bpm(),
    )
    .unwrap();
    assert_eq!(
        capture.midi.push(
            plan.stamp.generation,
            64_000,
            &[
                MidiEvent {
                    frame_offset: 160,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: MidiEventKind::NoteOn {
                        note_id: 1,
                        pitch: 60,
                        velocity: ndms_midi::normalized_velocity(80)
                    }
                },
                MidiEvent {
                    frame_offset: 640,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: MidiEventKind::NoteOff {
                        note_id: 1,
                        pitch: 60,
                        velocity: 0
                    }
                },
            ]
        ),
        2
    );
    let take = recorder.finish(66_000).unwrap();
    take.commit_session_slot(&mut session, &plan).unwrap();
    let note = &session.document().manifest()["tracks"][0]["sessionSlots"][0]["notes"][0];
    assert!((note["start"].as_f64().unwrap() - 0.01).abs() < 1e-12);
    assert!((note["length"].as_f64().unwrap() - 0.03).abs() < 1e-12);
    assert_eq!(
        session.document().manifest()["master"]["automation"][0],
        lane
    );
}
