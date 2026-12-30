// SPDX-License-Identifier: AGPL-3.0-only
// A project tempo changed during a take's count-in, after Nota ea4778c2. A key pressed in the
// count-in is on the playhead's beat then less the beats that were left (RenderLiveMidi.cpp
// 417-419, EngineRuntime.h 699-702). The playhead keeps its sample, so its beat moves
// (Transport.h 47-59). The clip opens where Record was pressed (EngineRecording.cpp 117-139) and
// grows left to an earlier note (RecordingMidiFold.cpp 296-320).

#[path = "support/journal.rs"]
mod journal;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, MidiMode, MidiRoute, ProjectTempo, Recording, RecordingConfig, RecordingError,
    Source, open_with_manual_tempo,
};
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

const GENERATION: u64 = 7;
const RATE: u32 = 48_000;
/// Beat 4 at 120 BPM.
const START: u64 = 96_000;
const FRAMES: u64 = 48_000;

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

fn message(on: bool, pitch: u8) -> MidiEvent {
    let note_id = pitch.into();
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

/// An edit that arrived with `left` frames of the count-in to go at 120 BPM.
fn edit(left: u64, bpm: f64, previous: f64) -> ProjectTempo {
    ProjectTempo {
        frame: START,
        beat: START as f64 * bpm / (60. * f64::from(RATE)),
        bpm,
        previous: Some(previous),
        held: false,
        region: None,
        count_in: Some(left),
        lane: None,
    }
}

enum Key {
    /// Frames before the take, counted at the tempo that the count-in started with.
    Before(u64),
    /// Frames after the take's first.
    After(u64),
}
use Key::{After, Before};

/// Records keys as (pressed, pitch, time). Returns the finished take and the same take recovered
/// after a crash.
fn take(
    root: &std::path::Path,
    changes: &[ProjectTempo],
    pass: Option<(f64, f64)>,
    keys: &[(bool, u8, Key)],
) -> [Recording; 2] {
    [true, false].map(|finish| record(root, changes, pass, keys, finish).unwrap())
}

fn record(
    root: &std::path::Path,
    changes: &[ProjectTempo],
    pass: Option<(f64, f64)>,
    keys: &[(bool, u8, Key)],
    finish: bool,
) -> Result<Recording, RecordingError> {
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
        audio_queue_frames: 1 << 17,
        event_queue_capacity: 64,
    };
    let (mut stream, mut recorder) = open_with_manual_tempo(root, config, None).unwrap();
    // The keys and the edits reach the journal on queues of their own.
    for (on, pitch, key) in keys {
        let event = [message(*on, *pitch)];
        assert_eq!(
            match *key {
                Before(left) => stream.midi.push_pickup(GENERATION, left, &event),
                After(frame) => stream.midi.push(GENERATION, START + frame, &event),
            },
            1
        );
    }
    for change in changes {
        assert!((stream.session).project_tempo(GENERATION, change.clone()));
    }
    recorder.complete_count_in().unwrap();
    if let Some((beat, bpm)) = pass {
        assert!(stream.session.tempo(GENERATION, START, beat, bpm, true));
        assert!(stream.session.change(GENERATION, START, 2, Some(0)));
    }
    let pcm = vec![[0.25; 2]; FRAMES as usize];
    assert_eq!(stream.audio[0].push(GENERATION, START, &pcm), pcm.len());
    let directory = recorder.directory().to_owned();
    if finish {
        recorder.finish(START + FRAMES)
    } else {
        assert!(recorder.flush());
        drop(recorder);
        journal::recover_after_drop(&directory)
    }
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

#[track_caller]
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
}

fn placed(take: &Recording, session: &ProjectSession) -> Value {
    let (document, _) = take.prepare_for_adoption(session, session.stamp()).unwrap();
    document.manifest().clone()
}

/// Notes as (pitch, song beat, length), and the clip's start and length.
fn midi(manifest: &Value) -> (Vec<(u64, f64, f64)>, f64, f64) {
    let clips = manifest["tracks"][1]["midiClips"].as_array().unwrap();
    assert_eq!(clips.len(), 1);
    let start = number(&clips[0]["startBeat"]);
    let mut notes = (clips[0]["notes"].as_array().unwrap().iter())
        .map(|note| {
            (
                note["pitch"].as_u64().unwrap(),
                start + number(&note["start"]),
                number(&note["length"]),
            )
        })
        .collect::<Vec<_>>();
    notes.sort_by_key(|note| note.0);
    (notes, start, number(&clips[0]["lengthBeats"]))
}

#[test]
fn keys_keep_the_beats_of_the_count_in_they_were_played_in() {
    let root = tempfile::tempdir().unwrap();
    let keys = [
        // Played and let go before the edit, across it, and after it.
        (true, 60, Before(36_000)),
        (false, 60, Before(30_000)),
        (true, 61, Before(30_000)),
        (false, 61, Before(12_000)),
        (true, 62, Before(12_000)),
        (false, 62, After(19_200)),
        (true, 63, After(9_600)),
        (false, 63, After(19_200)),
    ];
    // One beat of the count-in is left at every edit. The take starts on beat 5 at 150 BPM and on
    // beat 2 at 60 BPM. A note that ends before its start lasts 0.1 beat (lines 296-320).
    for (changes, bpm, notes, start, end) in [
        (
            vec![edit(24_000, 150., 120.)],
            150.,
            [(2.5, 0.25), (2.75, 1.75), (4.5, 1.5), (5.5, 0.5)],
            2.5,
            7.5,
        ),
        (
            vec![edit(24_000, 60., 120.)],
            60.,
            [(2.5, 0.25), (2.75, 0.1), (1.5, 0.9), (2.2, 0.2)],
            1.5,
            3.0,
        ),
        // The second edit arrives after the last keys of the count-in.
        (
            vec![edit(24_000, 60., 120.), edit(9_000, 150., 60.)],
            150.,
            [(2.5, 0.25), (2.75, 0.1), (1.5, 4.5), (5.5, 0.5)],
            1.5,
            7.5,
        ),
    ] {
        for pass in [None, Some((2. * bpm / 60., bpm))] {
            for recording in take(root.path(), &changes, pass, &keys) {
                let mut session = project(json!([]));
                session
                    .apply_manual(session.stamp(), &[Command::SetTempo { bpm }])
                    .unwrap();
                let manifest = placed(&recording, &session);
                assert_eq!(manifest["transport"]["bpm"], bpm);
                assert_eq!(manifest["master"], session.document().manifest()["master"]);
                let (played, clip, length) = midi(&manifest);
                for ((pitch, (beat, length)), actual) in (60..).zip(notes).zip(&played) {
                    assert_eq!(actual.0, pitch);
                    close(actual.1, beat);
                    close(actual.2, length);
                }
                close(clip, start);
                // Audio is laid out at the final tempo: EngineRecordingAudio.cpp 281-404.
                let audio = &manifest["tracks"][0]["audioClips"][0];
                close(number(&audio["startBeat"]), 2. * bpm / 60.);
                if !recording.interrupted() {
                    assert_eq!(audio["lengthFrames"], FRAMES);
                    close(clip + length, end);
                }
                let slots = &manifest["tracks"][2]["midiClips"];
                if pass.is_some() {
                    close(number(&slots[0]["startBeat"]), 2. * bpm / 60.);
                    if !recording.interrupted() {
                        close(number(&slots[0]["lengthBeats"]), bpm / 60.);
                    }
                }
            }
        }
    }
}

#[test]
fn the_clip_opens_where_record_was_pressed() {
    let root = tempfile::tempdir().unwrap();
    let keys = [(true, 60, After(9_600)), (false, 60, After(19_200))];
    // Beat 4 at 120 BPM is the sample of beat 5 at 150 and of beat 2 at 60 BPM.
    for (bpm, start, note) in [(150., 4., 5.5), (60., 2.2, 2.2)] {
        for recording in take(root.path(), &[edit(24_000, bpm, 120.)], None, &keys) {
            let mut session = project(json!([]));
            session
                .apply_manual(session.stamp(), &[Command::SetTempo { bpm }])
                .unwrap();
            let (notes, clip, _) = midi(&placed(&recording, &session));
            close(notes[0].1, note);
            close(clip, start);
        }
    }
}

#[test]
fn a_tempo_held_in_the_count_in_keeps_every_beat() {
    let root = tempfile::tempdir().unwrap();
    let lanes = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120}, {"beat": 6, "value": 120}, {"beat": 6, "value": 90}
    ]}]);
    let keys = [
        (true, 60, Before(36_000)),
        (false, 60, Before(12_000)),
        (true, 61, Before(12_000)),
        (false, 61, After(19_200)),
    ];
    let change = ProjectTempo {
        beat: 4.,
        previous: None,
        held: true,
        ..edit(24_000, 150., 120.)
    };
    for recording in take(root.path(), &[change], Some((4., 150.)), &keys) {
        let mut session = project(lanes.clone());
        session
            .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 150. }])
            .unwrap();
        assert!(session.tempo_overridden());
        let manifest = placed(&recording, &session);
        assert_eq!(manifest["master"], session.document().manifest()["master"]);
        let (notes, clip, _) = midi(&manifest);
        close(clip, 2.5);
        for (note, (beat, length)) in notes.iter().zip([(2.5, 1.), (3.5, 1.5)]) {
            close(note.1, beat);
            close(note.2, length);
        }
        close(
            number(&manifest["tracks"][0]["audioClips"][0]["startBeat"]),
            4.,
        );
    }
}

#[test]
fn an_edit_in_the_take_follows_one_in_its_count_in() {
    let root = tempfile::tempdir().unwrap();
    let keys = [
        (true, 60, Before(12_000)),
        (false, 60, After(9_600)),
        (true, 61, After(28_800)),
        (false, 61, After(38_400)),
    ];
    // Half a second into the take, the playhead is on beat 6.25 at 150 BPM and 2.5 at 60.
    let running = ProjectTempo {
        frame: START + 24_000,
        beat: 2.5,
        bpm: 60.,
        previous: Some(150.),
        held: false,
        region: None,
        count_in: None,
        lane: None,
    };
    let changes = [edit(24_000, 150., 120.), running];
    for pass in [None, Some((5., 150.))] {
        for recording in take(root.path(), &changes, pass, &keys) {
            let mut session = project(json!([]));
            session
                .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
                .unwrap();
            let manifest = placed(&recording, &session);
            let (notes, ..) = midi(&manifest);
            for (note, (beat, length)) in notes.iter().zip([(4.5, 1.), (2.6, 0.2)]) {
                close(note.1, beat);
                close(note.2, length);
            }
            close(
                number(&manifest["tracks"][0]["audioClips"][0]["startBeat"]),
                2.,
            );
        }
    }
}

#[test]
fn a_journal_refuses_a_count_in_edit_inside_the_take() {
    let root = tempfile::tempdir().unwrap();
    let change = ProjectTempo {
        frame: START + 1,
        ..edit(24_000, 150., 120.)
    };
    let keys = [(true, 60, After(9_600)), (false, 60, After(19_200))];
    for finish in [true, false] {
        let result = record(
            root.path(),
            std::slice::from_ref(&change),
            None,
            &keys,
            finish,
        );
        assert!(
            matches!(result, Err(RecordingError::Data("count-in tempo timing"))),
            "{:?}",
            result.err()
        );
    }
}
