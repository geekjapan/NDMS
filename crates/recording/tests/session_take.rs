// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use ndms_midi::{LaneOutput, MidiEvent, MidiEventKind, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_recording::{AudioRoute, MidiMode, MidiRoute, RecordingConfig, Source, open};
use ndms_session::{Command, ProjectSession, SessionTakeFollow, SessionTakeKind, SessionTakePlan};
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
fn f0996_session_slot_records_track_controllers_in_the_same_undo_step() {
    let base = project(1);
    let mut original = base.document().manifest().clone();
    original["tracks"][0]["automation"] = json!([
        {"target":7,"paramIndex":1,"points":[{"beat":0.0,"value":0.1},{"beat":6.0,"value":0.4}]},
        {"target":7,"paramIndex":1,"points":[]},
        {"target":7,"paramIndex":74,"suppressRead":true,"points":[{"beat":0.0,"value":0.25}]},
        {"target":7,"paramIndex":64,"points":[]},
        {"target":7,"paramIndex":2,"suppressRead":true,"points":[{"beat":0.0,"value":0.5}]}
    ]);
    let mut session = ProjectSession::new(base.document().with_manifest(original.clone()).unwrap());
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    let event = |frame_offset, kind| MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    };
    let cc = |controller, value| MidiEventKind::ControlChange { controller, value };
    let events = [
        event(50, cc(2, 127)),
        event(340, cc(1, 127)),
        event(340, cc(74, 127)),
        event(340, cc(64, 127)),
        event(340, cc(11, 127)),
        event(
            580,
            MidiEventKind::NoteOn {
                pitch: 60,
                note_id: 1,
                velocity: ndms_midi::normalized_velocity(100),
            },
        ),
        event(
            1060,
            MidiEventKind::NoteOff {
                pitch: 60,
                note_id: 1,
                velocity: 0,
            },
        ),
    ];
    assert_eq!(stream.midi.push(plan.stamp.generation, BEFORE, &events), 6);
    let recording = recorder.finish(START + 3_000).unwrap();
    let (stamp, follow) = recording.commit_session_slot(&mut session, &plan).unwrap();
    assert!(follow.is_some());

    let path = directory.path().join("session-controller.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    let track = &reopened.manifest()["tracks"][0];
    let slot = &track["sessionSlots"][0];
    assert_eq!(slot["notes"][0]["pitch"], 60);
    assert_eq!(slot["controllers"].as_array().unwrap().len(), 1);
    assert_eq!(slot["controllers"][0]["ctl"], 11);
    let lanes = &track["automation"];
    assert_eq!(lanes[1]["points"], json!([]));
    assert_ne!(lanes[2]["suppressRead"], true);
    assert_eq!(lanes[4], original["tracks"][0]["automation"][4]);
    for lane in [0, 2, 3] {
        let points = lanes[lane]["points"].as_array().unwrap();
        for beat in [4.01, 4.125] {
            assert!(
                points
                    .iter()
                    .any(|point| point["beat"] == beat && point["value"] == 1.0)
            );
        }
    }
    let tempo = TempoMap::from_manifest(reopened.manifest()).unwrap();
    let timeline = MidiTimeline::prepare(&reopened, &tempo, RATE).unwrap();
    let mut player = timeline.new_player();
    player.seek(START);
    assert_eq!(player.queue_slot_immediate(&timeline, 0, 0).unwrap(), START);
    let mut output = Vec::with_capacity(1024);
    player
        .process(&timeline, 1200, |event| output.push(event))
        .unwrap();
    // Nota reads a track's controller lanes where a host call begins, here 1200 frames after beat 4
    // (RenderMidiAndSynth.cpp:714-727).
    assert!(LaneOutput::new(1).send(&timeline, 0, (1200, 4.05), &mut output));
    assert!(output.iter().any(|event| {
        event.frame_offset == 480 && matches!(event.kind, MidiEventKind::NoteOn { pitch: 60, .. })
    }));
    for controller in [1, 11, 64, 74] {
        assert!(
            output
                .iter()
                .any(|event| event.kind.with_wire_controller() == cc(controller, 127)),
            "CC {controller}"
        );
    }

    let undone = session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0], *track);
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

/// EngineSessionSlots.cpp 537-542 counts bars with the base numerator, and 144-148
/// rounds an unquantized take to 4 beats.
#[test]
fn fixed_slot_length_ignores_the_meter_markers_at_the_playhead() {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "sceneCount":2,
        "transport":{"bpm":120,"timeSigNumerator":5,"timeSigDenominator":4,"meterMarkers":[
            {"bar":0,"numerator":3,"denominator":4},
            {"bar":2,"numerator":7,"denominator":8}
        ]},
        "session":{"launchQuant":0,"recordLength":8},
        "tracks":[{"type":1,"armed":true,"sessionTakeLengths":[{"scene":0,"mode":2,"bars":2,"beats":1}]}]
    })).unwrap();
    let session = ProjectSession::new(document);
    let tempo = TempoMap::from_manifest(session.document().manifest()).unwrap();
    for start in [0, 8 * 24_000] {
        let plan =
            SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, start).unwrap();
        assert_eq!(
            plan.stop_frame,
            Some(start + 11 * 24_000),
            "from frame {start}"
        );
        assert_eq!(plan.clip_length(&tempo, start + 11 * 24_000), Some(11.0));
        assert_eq!(plan.clip_length(&tempo, start + 7 * 24_000), Some(8.0));
        assert_eq!(plan.clip_length(&tempo, start + 24_000), Some(4.0));
    }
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

fn midi(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

/// Notes of `pitch`, at frames from the take's start.
fn note(pitch: u8, start: u32, end: u32) -> [MidiEvent; 2] {
    let note_id = u64::from(pitch);
    [
        MidiEventKind::NoteOn {
            pitch,
            note_id,
            velocity: 0.5,
        },
        MidiEventKind::NoteOff {
            pitch,
            note_id,
            velocity: 0,
        },
    ]
    .into_iter()
    .zip([start, end])
    .map(|(kind, frame)| midi(frame, kind))
    .collect::<Vec<_>>()
    .try_into()
    .unwrap()
}

/// Record `events`, whose frames count from the take's start, and stop on `stop`.
fn overdub(
    session: &mut ProjectSession,
    mut plan: SessionTakePlan,
    clip_start: Option<u64>,
    events: &[MidiEvent],
    stop: u64,
) -> Result<ndms_session::Stamp, ndms_recording::RecordingError> {
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    let mut events = events.to_vec();
    events.sort_by_key(|event| event.frame_offset);
    let generation = plan.stamp.generation;
    assert_eq!(
        stream.midi.push(generation, plan.start_frame, &events),
        events.len()
    );
    let recording = recorder.finish(plan.start_frame + stop).unwrap();
    plan.overdub_start = clip_start;
    let (stamp, follow) = recording.commit_session_slot(session, &plan)?;
    // Only a fresh take fires the slot's landing rule (EngineSession.cpp 587).
    assert_eq!(follow, None);
    Ok(stamp)
}

/// Beats 4 to 8 loop. Each lap plays two beats at 120 BPM and two at 60, or 144,000 frames.
fn looped_song(kind: u8, record_length: f64) -> ProjectSession {
    let mut manifest = project(kind).document().manifest().clone();
    manifest["transport"] = json!({"bpm":120,"loopOn":true,"loopStart":4.0,"loopEnd":8.0});
    manifest["session"]["recordLength"] = json!(record_length);
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0.0,"value":120.0},{"beat":6.0,"value":120.0},{"beat":6.0,"value":60.0}
    ]}]);
    manifest["tracks"][0]["automation"] = json!([{"target":7,"paramIndex":1,"points":[]}]);
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

const LAP: u64 = 144_000;

#[test]
fn f2228_a_take_over_the_song_loop_keeps_the_beats_that_its_slot_played() {
    let mut session = looped_song(1, 0.0);
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, START).unwrap();
    assert_eq!((plan.start_frame, plan.start_beat), (START, 4.0));
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    // Half a beat into the second lap, for one beat.
    let second = (LAP + 12_000) as u32;
    let mut events = note(60, second, second + 24_000).to_vec();
    let turn = |controller, value| MidiEventKind::ControlChange { controller, value };
    events.insert(1, midi(second, turn(11, 127)));
    // The knob of a lane turns in the last lap that lands, and stays where it is.
    events.push(midi(second + 2 * LAP as u32, turn(1, 127)));
    assert_eq!(stream.midi.push(plan.stamp.generation, START, &events), 4);
    let recording = recorder.finish(START + 4 * LAP + 24_000).unwrap();
    recording.commit_session_slot(&mut session, &plan).unwrap();

    // RenderSessionAndMonitor.cpp 222-247: 17 beats played, landed on whole bars.
    let track = &session.document().manifest()["tracks"][0];
    let slot = &track["sessionSlots"][0];
    assert_eq!(slot["lengthBeats"], 16.0);
    let close = |value: &serde_json::Value, expected: f64| {
        let value = value.as_f64().unwrap();
        assert!((value - expected).abs() < 1e-9, "{value} != {expected}");
    };
    close(&slot["notes"][0]["start"], 4.5);
    close(&slot["notes"][0]["length"], 1.0);
    assert_eq!(slot["controllers"][0]["ctl"], 11);
    close(&slot["controllers"][0]["beats"][0], 4.5);
    // The controller of a lane follows the playhead, which never leaves the loop.
    let points = track["automation"][0]["points"].as_array().unwrap();
    let written = points
        .iter()
        .filter(|point| point["value"] == 1.0)
        .map(|point| point["beat"].as_f64().unwrap())
        .collect::<Vec<_>>();
    assert!(!written.is_empty(), "{points:?}");
    close(&json!(written[0]), 4.5);
    close(&json!(written[written.len() - 1]), 8.0);
}

#[test]
fn f2228_an_audio_take_over_the_song_loop_is_measured_at_the_landing_tempo() {
    // EngineRecordingAudio.cpp 263-268 divides the frames by the beat of the landing tempo. The
    // take stops one beat into its fifth lap at 120 BPM, or three beats into it at 60.
    for (stop, length) in [(4 * LAP + 24_000, 24.0), (4 * LAP + 96_000, 16.0)] {
        let mut session = looped_song(0, 0.0);
        let track = session.track_id(0).unwrap();
        let plan = SessionTakePlan::new(&session, track, 0, RATE, START).unwrap();
        let mut config = configuration(&plan);
        config.audio.push(AudioRoute {
            track: 0,
            channels: 1,
            source: Source::Internal,
        });
        config.audio_queue_frames = 1 << 20;
        let directory = tempfile::tempdir().unwrap();
        let (mut stream, recorder) = open(directory.path(), config).unwrap();
        let frames = stop as usize;
        assert_eq!(
            stream.audio[0].push_frames(plan.stamp.generation, START, frames, |_| [0.25; 2]),
            frames
        );
        let recording = recorder.finish(START + stop).unwrap();
        recording.commit_session_slot(&mut session, &plan).unwrap();
        let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
        assert_eq!(slot["lengthBeats"], length);
    }
}

#[test]
fn f2228_a_fixed_length_over_the_song_loop_ends_at_the_tempo_of_each_lap() {
    for kind in [0, 1] {
        let session = looped_song(kind, 8.0);
        let track = session.track_id(0).unwrap();
        for (from, start_beat, stop) in [
            (START, 4.0, START + 2 * LAP),
            // From the seam, where the song returns to 120 BPM.
            (START + LAP - 100, 8.0, START + 3 * LAP),
        ] {
            let plan = SessionTakePlan::new(&session, track, 0, RATE, from).unwrap();
            assert_eq!(
                (plan.start_beat, plan.stop_frame),
                (start_beat, Some(stop)),
                "{kind}"
            );
        }
    }
}

fn filled(kind: u8, clip: serde_json::Value) -> ProjectSession {
    let mut manifest = project(kind).document().manifest().clone();
    manifest["session"] = json!({"launchQuant": 4});
    manifest["tracks"][0]["sessionSlots"] = json!([{"scene":1,"lengthBeats":4,"notes":[]}, clip]);
    manifest["tracks"][0]["sessionTakeLengths"] = json!([{"scene":0,"mode":2,"bars":1,"beats":0}]);
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

/// EngineSession.cpp 538-600 and RecordingMidiFold.cpp 226-254, 428-482.
#[test]
fn f2228_a_take_into_a_midi_clip_overdubs_its_loop() {
    const BEAT: u32 = 24_000;
    let clip = json!({
        "scene":0, "lengthBeats":2, "loop":true, "name":"Riff", "color":3, "launchMode":1,
        "notes":[{"pitch":36,"start":1,"length":0.5,"velocity":0.25}],
        "controllers":[{"channel":1,"ctl":1,"beats":[0.0,1.9],"values":[0.25,0.75]}]
    });
    let mut session = filled(1, clip.clone());
    let original = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let first_note = |session: &ProjectSession| {
        let clip = session.session_clip_id(track, 0).unwrap();
        (clip, session.note_id(clip, 0).unwrap())
    };
    let identity = first_note(&session);
    let plan = SessionTakePlan::new(&session, track, 0, RATE, BEFORE).unwrap();
    assert_eq!((plan.start_frame, plan.stop_frame), (START, None));
    assert_eq!(plan.overdub_length(), Some(2.0));
    assert_eq!(plan.follow, None);

    let wheel = |beat: f64, value: f32| {
        let frame = (beat * f64::from(BEAT)) as u32;
        midi(frame, MidiEventKind::controller(1, value))
    };
    let mut events = Vec::new();
    // In the first pass, over the loop's end, in the second pass, and held for longer than the
    // clip.
    events.extend(note(60, BEAT / 2, BEAT));
    events.extend(note(62, BEAT * 7 / 4, BEAT * 5 / 2));
    events.extend(note(64, BEAT * 3, BEAT * 13 / 4));
    events.extend(note(65, BEAT * 4, BEAT * 9));
    // The wheel moves late in the first pass and early in the second.
    events.extend([wheel(1.5, 1.0), wheel(2.25, 0.0), wheel(2.5, 0.5)]);
    let stamp = overdub(&mut session, plan, None, &events, u64::from(BEAT) * 10).unwrap();

    let slot = session.document().manifest()["tracks"][0]["sessionSlots"][1].clone();
    for key in [
        "scene",
        "lengthBeats",
        "loop",
        "name",
        "color",
        "launchMode",
    ] {
        assert_eq!(slot[key], clip[key], "{key}");
    }
    let notes = slot["notes"].as_array().unwrap();
    assert_eq!(notes[0], clip["notes"][0]);
    let placed = notes[1..]
        .iter()
        .map(|note| {
            let beats = |key: &str| note[key].as_f64().unwrap();
            (
                note["pitch"].as_u64().unwrap(),
                beats("start"),
                beats("length"),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        placed,
        [
            (60, 0.5, 0.5),
            (62, 1.75, 0.75),
            (64, 1.0, 0.25),
            (65, 0.0, 2.0)
        ]
    );
    // Each pass replaces what it reached: 1.5 to the loop's end, then 0.25 to 0.5.
    let curve = &slot["controllers"][0];
    assert_eq!(slot["controllers"].as_array().unwrap().len(), 1);
    let value = |beat: f64| {
        let points = |key: &str| {
            let points = curve[key].as_array().unwrap();
            points
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect::<Vec<_>>()
        };
        let (beats, values) = (points("beats"), points("values"));
        let next = beats.partition_point(|&point| point <= beat);
        let Some(&left) = beats.get(next.wrapping_sub(1)) else {
            return values[0];
        };
        let Some(&right) = beats.get(next) else {
            return values[next - 1];
        };
        values[next - 1] + (values[next] - values[next - 1]) * (beat - left) / (right - left)
    };
    for (beat, expected) in [
        (0.1, 0.25 + 0.5 * 0.1 / 1.9),
        (0.25, 0.0),
        (0.375, 0.25),
        (0.5, 0.5),
        (1.6, 1.0),
        (1.99, 1.0),
    ] {
        assert!(
            (value(beat) - expected).abs() < 1e-3,
            "{beat}: {}",
            value(beat)
        );
    }
    assert_eq!(first_note(&session), identity);

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("overdub.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"][0]["sessionSlots"][1], slot);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());

    // A clip that a later block started counts from there. What came before it falls on its start.
    let plan = SessionTakePlan::new(&session, track, 0, RATE, BEFORE).unwrap();
    let mut events = note(60, 100, 700).to_vec();
    events.extend(note(62, 512 + BEAT, 512 + 2 * BEAT));
    overdub(&mut session, plan, Some(START + 512), &events, 60_000).unwrap();
    let notes = &session.document().manifest()["tracks"][0]["sessionSlots"][1]["notes"];
    assert_eq!(
        (&notes[1]["start"], &notes[2]["start"]),
        (&json!(0.0), &json!(1.0))
    );

    // A take without a note or a move leaves the clip and the history alone.
    let before = (session.document().manifest().clone(), session.stamp());
    let plan = SessionTakePlan::new(&session, track, 0, RATE, BEFORE).unwrap();
    assert!(matches!(
        overdub(&mut session, plan, None, &[], 60_000),
        Err(ndms_recording::RecordingError::Empty)
    ));
    assert_eq!(
        (session.document().manifest().clone(), session.stamp()),
        before
    );
}

/// A take writes into the clip that it was planned over, not into one that took its place.
#[test]
fn f2228_a_take_never_writes_over_another_clip_of_the_same_length() {
    let mut session = filled(1, json!({"scene":0,"lengthBeats":4,"notes":[]}));
    let track = session.track_id(0).unwrap();
    let mut plan = SessionTakePlan::new(&session, track, 0, RATE, BEFORE).unwrap();
    let copy = Command::CopySessionSlot {
        source_track: track,
        source_scene: 1,
        track,
        scene: 0,
        move_slot: false,
    };
    session.apply(session.stamp(), &[copy]).unwrap();
    assert!(plan.follow_edit(&session));
    let replaced = (session.document().manifest().clone(), session.stamp());
    let events = note(60, 100, 700);
    assert!(overdub(&mut session, plan, None, &events, 60_000).is_err());
    assert_eq!(
        (session.document().manifest().clone(), session.stamp()),
        replaced
    );
}

/// EngineSession.cpp 485-535 and EngineRecordingAudio.cpp 247-280.
#[test]
fn f2228_a_take_into_an_audio_clip_replaces_its_audio_and_keeps_its_settings() {
    let clip = json!({
        "scene":0, "lengthBeats":2, "loop":false, "name":"Loop", "color":3, "launchMode":2,
        "quant":1, "audio":{"sample":"old.wav","gain":0.5,"startBeat":0.0}
    });
    let base = filled(0, json!({"scene":0}));
    let mut manifest = base.document().manifest().clone();
    manifest["tracks"][0]["sessionSlots"] = json!([clip]);
    let folder = tempfile::tempdir().unwrap();
    Audio {
        sample_rate: RATE,
        frames: vec![[0.5; 2]; 48_000],
    }
    .write_wav(&folder.path().join("old.wav"))
    .unwrap();
    std::fs::write(folder.path().join("project.json"), manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(folder.path()).unwrap());
    let original = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    assert_eq!(
        SessionTakePlan::changes_clip(&session, track, 0),
        Some(SessionTakeKind::Audio)
    );
    // The slot's own take length is for an empty slot. An open take is cut to whole quanta.
    let plan = SessionTakePlan::while_playing(&session, track, 0, RATE, START).unwrap();
    assert_eq!((plan.start_frame, plan.stop_frame), (START, None));
    assert_eq!((plan.follow, plan.overdub_length()), (None, None));
    let mut config = configuration(&plan);
    config.audio.push(AudioRoute {
        track: 0,
        channels: 2,
        source: Source::Internal,
    });
    let (mut stream, recorder) = open(folder.path(), config).unwrap();
    let frames = 90_000;
    let mut pushed = 0;
    while pushed < frames {
        let count = (frames - pushed).min(4_000);
        let frame = START + pushed as u64;
        let block = vec![[0.25, -0.25]; count];
        if stream.audio[0].available_frames() >= count {
            assert_eq!(
                stream.audio[0].push(plan.stamp.generation, frame, &block),
                count
            );
            pushed += count;
        }
        std::thread::yield_now();
    }
    let recording = recorder.finish(START + frames as u64).unwrap();
    let (stamp, follow) = recording.commit_session_slot(&mut session, &plan).unwrap();
    assert_eq!(follow, None);
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["lengthBeats"], 4.0);
    for key in ["scene", "loop", "name", "color", "launchMode", "quant"] {
        assert_eq!(slot[key], clip[key], "{key}");
    }
    assert_eq!(slot["audio"]["gain"], 1.0);
    let sample = slot["audio"]["sample"].as_str().unwrap();
    let taken = Audio::read(&session.document().resolve_sample(sample).unwrap()).unwrap();
    assert_eq!(taken.frames, vec![[0.25, -0.25]; frames]);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

/// EngineSession.cpp:442-590 never reads whether the track is armed.
#[test]
fn f2228_an_unarmed_track_records_into_an_empty_slot() {
    let base = project(1);
    let mut manifest = base.document().manifest().clone();
    manifest["tracks"][0]["armed"] = json!(false);
    let mut session = ProjectSession::new(base.document().with_manifest(manifest.clone()).unwrap());
    let original = session.document().manifest().clone();
    // Record scene still asks for an armed track. EngineSessionScenes.cpp:330-340.
    assert!(SessionTakePlan::first_armed_empty_track(&session, 0).is_none());
    let (_directory, recording, plan) = record_midi(&session, |start| {
        vec![(start + 132, key(60, true)), (start + 612, key(60, false))]
    });
    let (stamp, follow) = recording.commit_session_slot(&mut session, &plan).unwrap();
    assert!(follow.is_some());
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["notes"][0]["pitch"], 60);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

/// Record `events` at absolute frames, and stop at the plan's end or 9 beats after its start.
fn record_midi(
    session: &ProjectSession,
    events: impl FnOnce(u64) -> Vec<(u64, MidiEventKind)>,
) -> (
    tempfile::TempDir,
    ndms_recording::Recording,
    SessionTakePlan,
) {
    let plan =
        SessionTakePlan::new(session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    for (frame, kind) in events(plan.start_frame) {
        let event = MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        };
        assert_eq!(stream.midi.push(plan.stamp.generation, frame, &[event]), 1);
    }
    let stop = plan.stop_frame.unwrap_or(plan.start_frame + 9 * 24_000);
    let recording = recorder.finish(stop).unwrap();
    (directory, recording, plan)
}

/// One slot that already holds a clip, with an own take length and a landing rule that a take
/// over a clip ignores (EngineSession.cpp:492-506, 536-564).
fn filled_with_take_rules(kind: u8, record_length: f64, slot: serde_json::Value) -> ProjectSession {
    let base = project(kind);
    let mut manifest = base.document().manifest().clone();
    manifest["session"]["recordLength"] = json!(record_length);
    manifest["tracks"][0]["sessionTakeLengths"] = json!([{"scene":0,"mode":2,"bars":2,"beats":0}]);
    manifest["tracks"][0]["sessionSlots"] = json!([slot]);
    ProjectSession::new(base.document().with_manifest(manifest).unwrap())
}

fn overdub_beats(
    session: &mut ProjectSession,
    events: &[(f64, MidiEventKind)],
    beats: f64,
) -> (
    SessionTakePlan,
    Result<(ndms_session::Stamp, Option<SessionTakeFollow>), ndms_recording::RecordingError>,
) {
    let plan =
        SessionTakePlan::new(session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    let events: Vec<_> = events
        .iter()
        .map(|&(beat, kind)| MidiEvent {
            frame_offset: (beat * 24_000.0) as u32,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
        .collect();
    assert_eq!(
        stream.midi.push(plan.stamp.generation, START, &events),
        events.len()
    );
    let recording = recorder.finish(START + (beats * 24_000.0) as u64).unwrap();
    let landed = recording.commit_session_slot(session, &plan);
    (plan, landed)
}

fn key(pitch: u8, down: bool) -> MidiEventKind {
    let note_id = pitch.into();
    if down {
        MidiEventKind::NoteOn {
            pitch,
            note_id,
            velocity: ndms_midi::normalized_velocity(100),
        }
    } else {
        MidiEventKind::NoteOff {
            pitch,
            note_id,
            velocity: 0,
        }
    }
}

/// EngineRecordingAudio.cpp:251-279 puts a new recording into the clip and keeps its settings.
#[test]
fn f2228_an_audio_take_replaces_only_the_recording_of_a_filled_slot() {
    let held = json!({
        "scene":0,"name":"Old","color":3,"launchMode":2,"quant":1,"loop":false,"lengthBeats":8,
        "audio":{"sample":"samples/old.wav","gain":0.5,"takeId":3,"sourceOffsetFrames":40}
    });
    let mut session = filled_with_take_rules(0, 0.125, held.clone());
    let original = session.document().manifest().clone();
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    // The Session record length and quantum apply, and nothing follows the take.
    assert_eq!(
        (plan.start_frame, plan.stop_frame),
        (START, Some(START + 3_000))
    );
    assert_eq!(plan.follow, None);
    assert_eq!(plan.overdub_length(), None);
    let mut config = configuration(&plan);
    config.audio.push(AudioRoute {
        track: 0,
        channels: 2,
        source: Source::Internal,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    assert_eq!(
        stream.audio[0].push(plan.stamp.generation, START, &[[0.25; 2]; 3_000]),
        3_000
    );
    let recording = recorder.finish(START + 3_000).unwrap();
    let (stamp, follow) = recording.commit_session_slot(&mut session, &plan).unwrap();
    assert_eq!(follow, None);
    let slots = &session.document().manifest()["tracks"][0]["sessionSlots"];
    assert_eq!(slots.as_array().unwrap().len(), 1);
    let slot = &slots[0];
    for key in ["scene", "name", "color", "launchMode", "quant", "loop"] {
        assert_eq!(slot[key], held[key], "{key}");
    }
    assert_eq!(slot["lengthBeats"], 0.125);
    assert_eq!(slot["audio"]["gain"], 1.0);
    assert_eq!(slot["audio"]["sourceOffsetFrames"], 0);
    assert!(slot["audio"]["takeId"].is_null());
    assert_ne!(slot["audio"]["sample"], held["audio"]["sample"]);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

/// RecordingMidiFold.cpp:221-251 folds every lap into the loop and leaves the clip its notes.
#[test]
fn f2228_a_midi_take_adds_every_lap_to_the_clip_in_the_slot() {
    let held = json!({
        "scene":0,"name":"Loop","lengthBeats":4,"loop":true,
        "notes":[{"pitch":48,"start":1.0,"length":1.0,"velocity":0.5,"articulation":2}]
    });
    let mut session = filled_with_take_rules(1, 0.0, held.clone());
    let original = session.document().manifest().clone();
    let clip = |session: &ProjectSession| {
        session.document().manifest()["tracks"][0]["sessionSlots"][0].clone()
    };
    let (plan, landed) = overdub_beats(
        &mut session,
        &[
            (1.0, key(60, true)),
            (1.5, key(60, false)),
            (5.0, key(62, true)),
            (5.5, key(62, false)),
            (7.5, key(64, true)),
            (8.5, key(64, false)),
        ],
        9.0,
    );
    assert_eq!(plan.stop_frame, None);
    assert_eq!(plan.overdub_length(), Some(4.0));
    let (stamp, follow) = landed.unwrap();
    assert_eq!(follow, None);
    let slot = clip(&session);
    assert_eq!(
        (&slot["name"], &slot["loop"]),
        (&json!("Loop"), &json!(true))
    );
    assert_eq!(slot["lengthBeats"], 4.0);
    let notes = slot["notes"].as_array().unwrap();
    assert_eq!(notes[0], held["notes"][0]);
    let placed: Vec<_> = notes[1..]
        .iter()
        .map(|note| {
            (
                note["pitch"].as_u64().unwrap(),
                note["start"].as_f64().unwrap(),
                note["length"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(placed, [(60, 1.0, 0.5), (62, 1.0, 0.5), (64, 3.5, 1.0)]);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());

    // EngineSession.cpp:541: the Session record length counts over the laps of the loop.
    let mut session = filled_with_take_rules(1, 8.0, held);
    let (plan, landed) = overdub_beats(
        &mut session,
        &[
            (1.0, key(60, true)),
            (1.5, key(60, false)),
            (6.0, key(62, true)),
            (6.5, key(62, false)),
        ],
        10.0,
    );
    assert_eq!(plan.stop_frame, Some(START + 8 * 24_000));
    landed.unwrap();
    let slot = clip(&session);
    assert_eq!(slot["lengthBeats"], 4.0);
    assert_eq!(slot["notes"][2]["start"], 2.0);
}

#[test]
fn f2228_an_overdub_without_notes_leaves_the_clip_and_history_alone() {
    let mut session = filled_with_take_rules(1, 0.0, json!({"scene":0,"lengthBeats":4,"notes":[]}));
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let (_, landed) = overdub_beats(&mut session, &[], 6.0);
    assert!(matches!(landed, Err(ndms_recording::RecordingError::Empty)));
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

/// Each lap replaces only the span of a controller curve that it moved.
#[test]
fn f2228_an_overdub_moves_a_controller_from_where_a_lap_touches_it() {
    let mut session = filled_with_take_rules(
        1,
        0.0,
        json!({
            "scene":0,"lengthBeats":4,"notes":[],
            "controllers":[{"channel":1,"ctl":1,"beats":[0.0,3.5],"values":[0.25,0.75]}]
        }),
    );
    let cc = |value| MidiEventKind::ControlChange {
        controller: 1,
        value,
    };
    let (_, landed) = overdub_beats(&mut session, &[(5.0, cc(127)), (5.5, cc(0))], 6.0);
    landed.unwrap();
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    let curve = &slot["controllers"][0];
    let points: Vec<_> = curve["beats"]
        .as_array()
        .unwrap()
        .iter()
        .zip(curve["values"].as_array().unwrap())
        .map(|(beat, value)| (beat.as_f64().unwrap(), value.as_f64().unwrap()))
        .collect();
    assert_eq!(points.first(), Some(&(0.0, 0.25)), "{points:?}");
    assert_eq!(points.last(), Some(&(3.5, 0.75)), "{points:?}");
    assert!(points.contains(&(1.0, 1.0)), "{points:?}");
    assert!(points.contains(&(1.5, 0.0)), "{points:?}");
    // The take stopped at beat 2 of its second lap, where the authored curve goes on.
    assert!(
        points.iter().all(|&(beat, _)| beat <= 2.0 || beat == 3.5),
        "{points:?}"
    );
}

/// RecordingMidiFold.cpp:226-228 writes a note as long as it was played, and
/// EngineRecordingMidi.cpp:245-265 then rounds only the slot. RenderSessionAndMonitor.cpp:56-135
/// starts the note in every turn and ends it after the seam.
#[test]
fn a_note_held_past_the_rounded_slot_is_kept_and_sounds_over_the_seam() {
    let base = project(1);
    let mut manifest = base.document().manifest().clone();
    manifest["session"] = json!({"launchQuant": 1, "recordLength": 0});
    let mut session = ProjectSession::new(base.document().with_manifest(manifest.clone()).unwrap());
    let plan =
        SessionTakePlan::new(&session, session.track_id(0).unwrap(), 0, RATE, BEFORE).unwrap();
    assert_eq!((plan.start_frame, plan.stop_frame), (START, None));
    let mut config = configuration(&plan);
    config.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(directory.path(), config).unwrap();
    let at = |beat: f64, kind| MidiEvent {
        frame_offset: (beat * 24_000.0) as u32 + (START - BEFORE) as u32,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    };
    let on = |pitch| MidiEventKind::NoteOn {
        pitch,
        note_id: u64::from(pitch),
        velocity: ndms_midi::normalized_velocity(100),
    };
    let off = |pitch| MidiEventKind::NoteOff {
        pitch,
        note_id: u64::from(pitch),
        velocity: 0,
    };
    let control = |value| MidiEventKind::ControlChange {
        controller: 11,
        value,
    };
    let events = [
        at(0.25, on(61)),
        at(0.5, control(127)),
        at(1.125, on(62)),
        at(1.25, control(0)),
        at(1.375, off(61)),
        at(1.4375, off(62)),
    ];
    assert_eq!(stream.midi.push(plan.stamp.generation, BEFORE, &events), 6);
    let recording = recorder.finish(START + 34_800).unwrap();
    let (stamp, _) = recording.commit_session_slot(&mut session, &plan).unwrap();

    let path = directory.path().join("long.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    let slot = &reopened.manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["lengthBeats"], 1.0);
    let notes: Vec<_> = slot["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| ["pitch", "start", "length"].map(|key| note[key].as_f64().unwrap()))
        .collect();
    assert_eq!(notes, [[61.0, 0.25, 1.125], [62.0, 1.125, 0.3125]]);
    assert_eq!(slot["controllers"][0]["beats"], json!([0.5, 1.25]));

    let tempo = TempoMap::from_manifest(reopened.manifest()).unwrap();
    let timeline = MidiTimeline::prepare(&reopened, &tempo, RATE).unwrap();
    let mut player = timeline.new_player();
    player.seek(START);
    player.queue_slot_immediate(&timeline, 0, 0).unwrap();
    let mut heard = Vec::new();
    for block in 0..150_u64 {
        player
            .process(&timeline, 512, |event| {
                let beat = (block * 512 + u64::from(event.frame_offset)) as f64 / 24_000.0;
                match event.kind {
                    MidiEventKind::NoteOn { pitch, .. } => heard.push((beat, pitch, true)),
                    MidiEventKind::NoteOff { pitch, .. } => heard.push((beat, pitch, false)),
                    _ => {}
                }
            })
            .unwrap();
    }
    assert_eq!(
        heard,
        [
            (0.25, 61, true),
            (1.25, 61, true),
            (1.375, 61, false),
            (2.25, 61, true),
            (2.375, 61, false),
        ]
    );

    let landed = session.document().manifest().clone();
    let undone = session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &landed);
}
