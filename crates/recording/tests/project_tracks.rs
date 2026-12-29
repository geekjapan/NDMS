// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 finds the tracks of a finished take by ID and leaves out the ones that are gone
// (EngineRecordingAudio.cpp:205, EngineSessionPass.cpp writePassTrack).

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, MidiMode, MidiRoute, Recording, RecordingConfig, RecordingError, Source, open,
};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

const GENERATION: u64 = 7;
const RATE: u32 = 48_000;
const START: u64 = 96_000;
const END: u64 = START + 96_000;

fn level(track: usize, frame: u64) -> [f32; 2] {
    [(frame % 1_000 + 1) as f32 / (1_024. * (track + 1) as f32); 2]
}

fn named(kind: u8, name: &str) -> Value {
    json!({"type": kind, "name": name})
}

/// The tracks the take started with: two audio lanes, one MIDI lane and one Session track.
fn started() -> Vec<Value> {
    let mut slots = named(1, "Slots");
    slots["sessionSlots"] = json!([
        {"scene": 0, "lengthBeats": 1, "notes": [{"pitch": 72, "length": 0.5}]}
    ]);
    vec![
        named(0, "First"),
        named(1, "Keys"),
        slots,
        named(0, "Second"),
    ]
}

fn session(tracks: Vec<Value>) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120}, "sceneCount": 1, "tracks": tracks
            }))
            .unwrap(),
    )
}

fn take(root: &std::path::Path) -> Recording {
    let config = RecordingConfig {
        generation: GENERATION,
        sample_rate: RATE,
        start_frame: START,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: [0, 3]
            .map(|track| AudioRoute {
                track,
                channels: 2,
                source: Source::Internal,
            })
            .into(),
        midi: vec![MidiRoute {
            track: 1,
            mode: MidiMode::Overdub,
        }],
        session_slots: true,
        audio_queue_frames: 1 << 18,
        event_queue_capacity: 64,
    };
    let (mut stream, recorder) = open(root, config).unwrap();
    assert!(stream.session.tempo(GENERATION, START, 4., 120., true));
    assert!(stream.session.change(GENERATION, START, 2, Some(0)));
    for (lane, track) in [(0, 0), (1, 3)] {
        let pcm = (START..END).map(|f| level(track, f)).collect::<Vec<_>>();
        assert_eq!(stream.audio[lane].push(GENERATION, START, &pcm), pcm.len());
    }
    let note = |kind| MidiEvent {
        frame_offset: 0,
        track: 1,
        role: 0,
        channel: 0,
        kind,
    };
    let (note_id, pitch) = (1, 60);
    let on = note(MidiEventKind::NoteOn {
        note_id,
        pitch,
        velocity: 0.75,
    });
    let off = note(MidiEventKind::NoteOff {
        note_id,
        pitch,
        velocity: 0,
    });
    assert_eq!(stream.midi.push(GENERATION, START + 24_001, &[on]), 1);
    assert_eq!(stream.midi.push(GENERATION, START + 48_003, &[off]), 1);
    recorder.finish(END).unwrap()
}

/// Everything the take wrote, without the asset name that every preparation chooses again.
fn material(document: &ProjectDocument, name: &str) -> (Vec<[f32; 2]>, Value) {
    let tracks = document.manifest()["tracks"].as_array().unwrap();
    let mut track = tracks
        .iter()
        .find(|track| track["name"] == name)
        .unwrap_or_else(|| panic!("no track {name}"))
        .clone();
    let mut pcm = Vec::new();
    let clips = track.get_mut("audioClips").and_then(Value::as_array_mut);
    for clip in clips.into_iter().flatten() {
        let path = document
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        pcm.extend(ndms_media::Audio::read(&path).unwrap().frames);
        clip["sample"] = Value::Null;
    }
    (pcm, track)
}

fn placed(take: &Recording, tracks: Vec<Value>) -> ProjectDocument {
    let session = session(tracks);
    take.prepare_for_adoption(&session, session.stamp())
        .unwrap()
        .0
}

#[test]
fn a_take_lands_on_its_own_tracks_after_they_are_added_removed_and_reordered() {
    let root = tempfile::tempdir().unwrap();
    let mut take = take(root.path());
    let plain = placed(&take, started());
    let expected = |name| material(&plain, name);
    let (first, _) = expected("First");
    assert_eq!(first.len() as u64, END - START);
    assert!(
        first
            .iter()
            .zip(START..)
            .all(|(pcm, f)| *pcm == level(0, f))
    );
    assert_eq!(expected("Keys").1["midiClips"][0]["notes"][0]["pitch"], 60);
    assert_eq!(expected("Slots").1["midiClips"][0]["notes"][0]["pitch"], 72);

    // Slots, a new track, Second, First, Keys.
    let [first, keys, slots, second] = started().try_into().unwrap();
    take.follow_tracks(vec![Some(3), Some(4), Some(0), Some(2)]);
    let moved = placed(
        &take,
        vec![slots, named(0, "New"), second, first, keys.clone()],
    );
    for name in ["First", "Keys", "Slots", "Second"] {
        assert_eq!(material(&moved, name), expected(name), "{name}");
    }
    assert_eq!(material(&moved, "New"), (Vec::new(), named(0, "New")));

    // Only the lanes whose tracks still exist land.
    take.follow_tracks(vec![None, Some(0), None, Some(1)]);
    let left = placed(&take, vec![keys, named(0, "Second")]);
    for name in ["Keys", "Second"] {
        assert_eq!(material(&left, name), expected(name), "{name}");
    }

    take.follow_tracks(vec![None; 4]);
    let session = session(vec![named(0, "Other")]);
    assert!(matches!(
        take.prepare_for_adoption(&session, session.stamp()),
        Err(RecordingError::Empty)
    ));
    // The files stay with the recording, so nothing captured is lost.
    assert!(take.takes()[0].audio.iter().all(|lane| lane.path.is_file()));
}

#[test]
fn a_slot_deleted_during_the_take_leaves_the_other_lanes_in_place() {
    let root = tempfile::tempdir().unwrap();
    let mut take = take(root.path());
    let plain = placed(&take, started());
    let mut tracks = started();
    tracks[2] = named(1, "Slots");
    let refused = session(tracks.clone());
    // Without an edit, a missing slot still means that this is another project.
    assert!(
        take.prepare_for_adoption(&refused, refused.stamp())
            .is_err()
    );

    take.follow_tracks((0..4).map(Some).collect());
    let edited = placed(&take, tracks);
    for name in ["First", "Keys", "Second"] {
        assert_eq!(material(&edited, name), material(&plain, name), "{name}");
    }
    assert_eq!(material(&edited, "Slots").1, named(1, "Slots"));
}

#[test]
fn a_lane_whose_source_was_deleted_ends_there() {
    // Nota ea4778c2 makes the clip as long as the lane (EngineRecordingAudio.cpp materialiseCaptureLane).
    let root = tempfile::tempdir().unwrap();
    let mut take = take(root.path());
    let plain = placed(&take, started());
    take.end_internal_audio(START + 30_007);
    let ended = placed(&take, started());
    for name in ["First", "Second"] {
        let (_, mut expected) = material(&plain, name);
        assert_eq!(expected["audioClips"][0]["lengthFrames"], END - START);
        expected["audioClips"][0]["lengthFrames"] = json!(30_007);
        assert_eq!(material(&ended, name).1, expected);
    }
    for name in ["Keys", "Slots"] {
        assert_eq!(material(&ended, name), material(&plain, name));
    }

    take.end_internal_audio(START);
    let silent = placed(&take, started());
    for (name, track) in [("First", 0), ("Second", 3)] {
        assert_eq!(material(&silent, name), (vec![], started()[track].clone()));
    }
    assert_eq!(material(&silent, "Keys"), material(&plain, "Keys"));
}
