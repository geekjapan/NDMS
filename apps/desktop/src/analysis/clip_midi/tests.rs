// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex, mpsc};

use ndms_analysis::Cancellation;
use ndms_project::ProjectDocument;
use ndms_session::{AudioAnalysisReceipt, Command, ProjectSession};
use serde_json::{Value, json};

use super::*;
use crate::analysis::{AnalysisPanel, ClipAnalysis, Completed, Task, Worker};

#[test]
fn synthetic_transcription_commits_the_trimmed_clip_at_its_tempo_in_one_undo_step() {
    let (scratch, mut session) = project(|manifest| {
        manifest["master"]["automation"] = json!([{
            "target": 6,
            "points": [
                {"beat": 0, "value": 60}, {"beat": 3, "value": 60}, {"beat": 3, "value": 120},
            ],
        }]);
    });
    let source_clip = session.document().manifest()["tracks"][0]["audioClips"][0].clone();
    let original = std::fs::read(scratch.path().join("source.wav")).unwrap();
    let mut panel = AnalysisPanel::default();
    let cancel = Cancellation::default();
    let mut job = Job {
        cancellation: &cancel,
        progress: &mut |_| {},
    };
    let source = source(&session);
    let mut input = playback_input(&source, &session, &mut job);
    let audio = input.audio(&mut job).unwrap();
    assert_eq!(audio.frames.len(), 16_000);
    assert!(audio.frames[0][0] > 0.49);
    assert!(audio.frames[8000][0] < -0.49);
    let edit = input
        .prepare_edit(
            source,
            MidiMode::Harmony,
            vec![note(60, 1.25, 1.75)],
            &mut job,
        )
        .unwrap();
    post_synthetic_result(&mut panel, edit);
    let AudioAnalysisReceipt::Midi { notes, track } =
        panel.finish_clip_analysis(&mut session).unwrap().1.unwrap()
    else {
        panic!("expected the new MIDI track");
    };
    assert_eq!(notes, 1);
    assert_eq!(session.track_id(1), Some(track));
    let manifest = session.document().manifest();
    assert_eq!(manifest["tracks"][0]["audioClips"][0], source_clip);
    assert_eq!(manifest["tracks"][1]["instrument"]["kind"], 6);
    let result = &manifest["tracks"][1]["midiClips"][0];
    assert_eq!(result["startBeat"], 2.0);
    assert_eq!(result["lengthBeats"], 3.0);
    assert_eq!(result["notes"][0]["start"], 1.5);
    assert_eq!(result["notes"][0]["length"], 1.0);
    assert_eq!(result["notes"][0]["pitch"], 60);
    assert!(panel.finish_clip_analysis(&mut session).is_none());
    assert_eq!(
        std::fs::read(scratch.path().join("source.wav")).unwrap(),
        original
    );
    session.undo(session.stamp()).unwrap();
    assert!(session.track_id(1).is_none());
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.track_id(1), Some(track));

    let destination = scratch.path().join("Converted.nota");
    ndms_storage::save_as(session.document(), &destination).unwrap();
    let saved = ProjectDocument::open(&destination).unwrap();
    assert_eq!(
        saved.manifest()["tracks"][1]["midiClips"][0]["notes"],
        session.document().manifest()["tracks"][1]["midiClips"][0]["notes"],
    );
}

#[test]
fn synthetic_melody_follows_the_reversed_warp_trim_and_excludes_overlapping_notes() {
    let (_scratch, mut session) = project(|manifest| {
        let clip = &mut manifest["tracks"][0]["audioClips"][0];
        clip["warpEnabled"] = json!(1);
        clip["warpMarkers"] = json!([
            {"src": 8000, "beat": 0}, {"src": 16000, "beat": 4}, {"src": 24000, "beat": 6},
        ]);
        clip["warpPlayStart"] = json!(2);
        clip["warpPlayEnd"] = json!(6);
        clip["reversed"] = json!(true);
    });
    let source = source(&session);
    let cancel = Cancellation::default();
    let mut job = Job {
        cancellation: &cancel,
        progress: &mut |_| {},
    };
    let mut input = playback_input(&source, &session, &mut job);
    let audio = input.audio(&mut job).unwrap();
    assert_eq!(audio.frames.len(), 12_000);
    assert!(audio.frames[0][0] < -0.49);
    let edit = input
        .prepare_edit(
            source,
            MidiMode::Melody,
            vec![note(60, 0.5, 1.25), note(64, 0.5, 0.75)],
            &mut job,
        )
        .unwrap();
    edit.commit(&mut session).unwrap();
    let result = &session.document().manifest()["tracks"][1]["midiClips"][0];
    assert_eq!(result["lengthBeats"], 4.0);
    let notes = result["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 60);
    assert_eq!(notes[0]["start"], 1.0);
    assert_eq!(notes[0]["length"], 2.0);
}

#[test]
fn synthetic_notes_use_the_authored_warp_window_even_before_the_first_marker() {
    for (low, high, reverse, onset, end, expected_start, expected_length) in [
        (0.0, 3.0, false, 0.5, 0.75, 2.0, 0.5),
        (0.5, 2.5, false, 0.0, 0.25, 0.5, 0.5),
        (0.5, 2.5, true, 0.25, 0.75, 0.5, 1.0),
        (1.5, 2.5, true, 0.25, 0.5, 0.5, 0.5),
    ] {
        let (_scratch, mut session) = project(|manifest| {
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            clip["warpEnabled"] = json!(1);
            clip["warpMarkers"] = json!([{"src": 0, "beat": 1}, {"src": 8000, "beat": 3}]);
            clip["warpPlayStart"] = json!(low);
            clip["warpPlayEnd"] = json!(high);
            clip["reversed"] = json!(reverse);
        });
        let source = source(&session);
        let mut job = Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        };
        playback_input(&source, &session, &mut job)
            .prepare_edit(
                source,
                MidiMode::Harmony,
                vec![note(60, onset, end)],
                &mut job,
            )
            .unwrap()
            .commit(&mut session)
            .unwrap();
        let clip = &session.document().manifest()["tracks"][1]["midiClips"][0];
        assert_eq!(clip["lengthBeats"], high - low);
        assert_eq!(clip["notes"][0]["start"], expected_start);
        assert_eq!(clip["notes"][0]["length"], expected_length);
    }
}

#[test]
fn synthetic_melody_stays_monophonic_when_warp_compresses_notes() {
    let (_scratch, mut session) = project(|manifest| {
        let clip = &mut manifest["tracks"][0]["audioClips"][0];
        clip["warpEnabled"] = json!(1);
        clip["warpMarkers"] = json!([{"src": 0, "beat": 0}, {"src": 8000, "beat": 0.2}]);
    });
    let source = source(&session);
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    playback_input(&source, &session, &mut job)
        .prepare_edit(
            source,
            MidiMode::Melody,
            vec![note(60, 0.0, 0.15), note(62, 0.20, 0.35)],
            &mut job,
        )
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let notes = session.document().manifest()["tracks"][1]["midiClips"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["pitch"], 60);
    assert_eq!(notes[1]["pitch"], 62);
    let first_end = notes[0]["start"].as_f64().unwrap() + notes[0]["length"].as_f64().unwrap();
    let second_start = notes[1]["start"].as_f64().unwrap();
    assert!((second_start - 0.04).abs() < 1e-12);
    assert!(first_end <= second_start);
}

#[test]
fn synthetic_transcription_uses_live_tempo_and_rejects_a_resumed_tempo_lane() {
    let (_scratch, mut session) = project(|manifest| {
        manifest["master"]["automation"] = json!([{
            "target": 6, "points": [{"beat": 0, "value": 60}],
        }]);
        manifest["tracks"][0]["audioClips"][0]["lengthFrames"] = json!(8000);
    });
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 120.0 }])
        .unwrap();
    assert_eq!(session.manual_tempo_bpm(), Some(120.0));

    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let mut convert = |session: &ProjectSession| {
        let source = source(session);
        playback_input(&source, session, &mut job)
            .prepare_edit(
                source,
                MidiMode::Harmony,
                vec![note(60, 0.5, 0.75)],
                &mut job,
            )
            .unwrap()
    };
    convert(&session).commit(&mut session).unwrap();
    let clip = &session.document().manifest()["tracks"][1]["midiClips"][0];
    assert_eq!(clip["lengthBeats"], 2.0);
    assert_eq!(clip["notes"][0]["start"], 1.0);

    let mut panel = AnalysisPanel::default();
    post_synthetic_result(&mut panel, convert(&session));
    let stamp = session.stamp();
    session.reenable_all_automation(stamp).unwrap();
    assert_eq!(session.stamp().generation, stamp.generation);
    assert!(session.stamp().revision > stamp.revision);
    assert!(panel.finish_clip_analysis(&mut session).unwrap().1.is_err());
    assert!(session.track_id(2).is_none());
}

#[test]
fn cancelled_and_stale_synthetic_completions_leave_the_project_unchanged() {
    let (_scratch, mut session) = project(|_| {});
    let cancel = Cancellation::default();
    let mut job = Job {
        cancellation: &cancel,
        progress: &mut |_| {},
    };
    let mut panel = AnalysisPanel::default();
    let make_edit = |session: &ProjectSession, job: &mut Job<'_>| {
        let source = source(session);
        playback_input(&source, session, job)
            .prepare_edit(source, MidiMode::Harmony, vec![note(60, 0.5, 0.75)], job)
            .unwrap()
    };

    let cancellation = post_synthetic_result(&mut panel, make_edit(&session, &mut job));
    cancellation.cancel();
    assert!(panel.finish_clip_analysis(&mut session).unwrap().1.is_err());
    assert!(!session.can_undo());

    post_synthetic_result(&mut panel, make_edit(&session, &mut job));
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Changed".into(),
            }],
        )
        .unwrap();
    assert_eq!(
        panel
            .finish_clip_analysis(&mut session)
            .unwrap()
            .1
            .err()
            .unwrap(),
        "The project changed while transcribing the audio clip."
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Changed"
    );
    assert!(session.track_id(1).is_none());

    post_synthetic_result(&mut panel, make_edit(&session, &mut job));
    panel.poll_worker();
    panel.discard_conversion();
    assert!(panel.finish_clip_analysis(&mut session).is_none());
    assert!(session.track_id(1).is_none());
}

#[test]
fn unavailable_selected_model_is_reported_and_silence_cannot_edit_the_project() {
    let (scratch, session) = project(|manifest| {
        manifest["tracks"][0]["audioClips"][0]["sourceOffsetFrames"] = json!(0);
        manifest["tracks"][0]["audioClips"][0]["lengthFrames"] = json!(8000);
    });
    let stamp = session.stamp();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    for mode in [MidiMode::Melody, MidiMode::Harmony] {
        let analyze = |folder, job: &mut Job<'_>| {
            transcribe_clip(
                source(&session),
                session.playback_tempo().unwrap(),
                mode,
                folder,
                job,
            )
        };
        assert!(matches!(
            analyze(None, &mut job),
            Err(AnalysisError::Audio("no notes found in the audio clip"))
        ));
        assert!(matches!(
            analyze(Some(scratch.path()), &mut job),
            Err(AnalysisError::Asset(_) | AnalysisError::Runtime)
        ));
    }
    assert_eq!(session.stamp(), stamp);
    assert!(session.track_id(1).is_none());
}

fn project(customize: impl FnOnce(&mut Value)) -> (tempfile::TempDir, ProjectSession) {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("source.wav");
    let audio = Audio {
        sample_rate: 8000,
        frames: [[0.0; 2], [0.5; 2], [-0.5; 2], [0.0; 2]]
            .into_iter()
            .flat_map(|frame| std::iter::repeat_n(frame, 8000))
            .collect(),
    };
    audio.write_wav(&path).unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, sample) = document.sample_files().next().unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 0, "name": "Audio",
        "audioClips": [{
            "sample": sample, "startBeat": 2, "sourceOffsetFrames": 8000,
            "lengthFrames": 16000, "active": true,
        }],
    }]);
    customize(&mut manifest);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (scratch, session)
}

fn playback_input(
    source: &AudioClipAnalysis,
    session: &ProjectSession,
    job: &mut Job<'_>,
) -> MidiInput {
    MidiInput::open(
        source,
        session.playback_tempo().unwrap(),
        Timing::Playback,
        job,
    )
    .unwrap()
}

fn source(session: &ProjectSession) -> AudioClipAnalysis {
    session
        .prepare_audio_clip_analysis(session.stamp(), session.track_id(0).unwrap(), 0)
        .unwrap()
}

fn note(midi: u8, start_seconds: f64, end_seconds: f64) -> Note {
    Note {
        midi,
        start_seconds,
        end_seconds,
        amplitude: 0.8,
    }
}

fn post_synthetic_result(panel: &mut AnalysisPanel, edit: AudioAnalysisEdit) -> Arc<Cancellation> {
    let (send, result) = mpsc::sync_channel(1);
    let cancellation = Arc::new(Cancellation::default());
    panel.worker = Some(Worker {
        task: Task::Clip(ClipAnalysis::BasicPitch(MidiMode::Harmony)),
        cancellation: cancellation.clone(),
        progress: Arc::new(Mutex::new(None)),
        result,
    });
    assert!(send.send(Ok(Completed::Clip(Box::new(edit)))).is_ok());
    cancellation
}

#[test]
fn f0840_source_read_stops_at_thirty_million_frames_without_shortening_the_midi_clip() {
    let (scratch, mut session) = project(|manifest| {
        let clip = &mut manifest["tracks"][0]["audioClips"][0];
        clip["sourceOffsetFrames"] = json!(100.75);
        clip["lengthFrames"] = json!(30_000_001);
    });
    let path = scratch.path().join("source.wav");
    let mut file = std::fs::File::create(path).unwrap();
    Audio::write_wav_header(&mut file, 48_000, 30_000_200, 2).unwrap();
    file.set_len(44 + 30_000_200 * 8).unwrap();
    drop(file);
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let source = source(&session);
    let input = MidiInput::open(
        &source,
        session.playback_tempo().unwrap(),
        Timing::Source,
        &mut job,
    )
    .unwrap();
    assert_eq!(input.frames, 100..30_000_100);
    input
        .prepare_edit(
            source,
            MidiMode::Harmony,
            vec![note(69, 312.5, 313.)],
            &mut job,
        )
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let clip = &session.document().manifest()["tracks"][1]["midiClips"][0];
    let beats = 30_000_001. / 24_000.;
    assert!((clip["lengthBeats"].as_f64().unwrap() - beats).abs() < 1e-9);
    assert!((clip["notes"][0]["start"].as_f64().unwrap() - beats / 2.).abs() < 1e-9);
}

#[test]
fn f0840_melody_selects_by_amplitude_times_duration_and_keeps_touching_notes() {
    let (_scratch, mut session) = project(|_| {});
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let source = source(&session);
    let input = MidiInput::open(
        &source,
        session.playback_tempo().unwrap(),
        Timing::Source,
        &mut job,
    )
    .unwrap();
    let chord = vec![
        Note {
            amplitude: 0.9,
            ..note(76, 0.25, 0.65)
        },
        Note {
            amplitude: 0.5,
            ..note(69, 0.1, 1.1)
        },
        Note {
            amplitude: 0.25,
            ..note(74, 1.1, 1.6)
        },
    ];
    input
        .prepare_edit(source, MidiMode::Melody, chord, &mut job)
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let notes = session.document().manifest()["tracks"][1]["midiClips"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["pitch"], 69);
    assert_eq!(notes[0]["velocity"], 64. / 127.);
    assert_eq!(notes[1]["pitch"], 74);
    assert_eq!(notes[1]["velocity"], 32. / 127.);
}

// MainWindow.Convert.cs:28 converts every clip over its displayed length. Moving a bar line onto
// the recording leaves a clip with a clock of its own, and it still converts.
#[test]
fn f0840_a_clip_that_kept_its_timing_after_a_tempo_edit_converts() {
    for warp in [false, true] {
        // The clip was two seconds, or four beats at 120. The song now has one beat in the
        // first of them and two in the second.
        let (_scratch, mut session) = project(|manifest| {
            manifest["master"]["automation"] = json!([{
                "target": 6,
                "points": [
                    {"beat": 0, "value": 60}, {"beat": 2, "value": 60}, {"beat": 2, "value": 120},
                ],
            }]);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            clip["startBeat"] = json!(1);
            clip["retainedTiming"] = json!({
                "originalStartBeat": 2, "flatBpm": 120, "startSeconds": 1, "endSeconds": 3,
                "tempoPoints": [],
            });
            if warp {
                clip["warpEnabled"] = json!(1);
                clip["warpMarkers"] = json!([{"src": 8000, "beat": 0}, {"src": 24000, "beat": 4}]);
            }
        });
        let mut job = Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        };
        for (timing, start, length) in [
            (Timing::Playback, 1.5, 1.0),
            // The model's notes spread evenly, as the original spreads all of them.
            (Timing::Source, 1.875, 0.75),
        ] {
            let source = source(&session);
            let tempo = session.playback_tempo().unwrap();
            let input = MidiInput::open(&source, tempo, timing, &mut job).unwrap();
            let found = vec![note(60, 1.25, 1.75)];
            input
                .prepare_edit(source, MidiMode::Harmony, found, &mut job)
                .unwrap()
                .commit(&mut session)
                .unwrap();
            let result = &session.document().manifest()["tracks"][1]["midiClips"][0];
            assert_eq!(result["startBeat"], 1.0, "{warp}");
            assert!(
                (number(result, "lengthBeats") - 3.0).abs() < 1e-9,
                "{result}"
            );
            let note = &result["notes"][0];
            assert!((number(note, "start") - start).abs() < 1e-9, "{result}");
            assert!((number(note, "length") - length).abs() < 1e-9, "{result}");
            session.undo(session.stamp()).unwrap();
        }
    }
}

// The same rule for a repeated clip: the source once, over all of its length.
#[test]
fn f0840_a_repeated_clip_converts_over_its_whole_length() {
    let (_scratch, mut session) = project(|manifest| {
        manifest["tracks"][0]["audioClips"][0]["loop"] =
            json!({"begin": 0, "end": 4, "offset": 0, "duration": 8});
    });
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let source = source(&session);
    playback_input(&source, &session, &mut job)
        .prepare_edit(
            source,
            MidiMode::Harmony,
            vec![note(60, 0.5, 0.75)],
            &mut job,
        )
        .unwrap()
        .commit(&mut session)
        .unwrap();
    let result = &session.document().manifest()["tracks"][1]["midiClips"][0];
    assert_eq!(number(result, "lengthBeats"), 8.0);
    assert_eq!(number(&result["notes"][0], "start"), 2.0);
    assert_eq!(number(&result["notes"][0], "length"), 1.0);
}

fn number(row: &Value, field: &str) -> f64 {
    row[field].as_f64().unwrap()
}
