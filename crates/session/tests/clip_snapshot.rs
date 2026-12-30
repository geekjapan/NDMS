// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::PathBuf;

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(tracks: Value) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply(session.stamp(), commands).unwrap();
}

fn midi_clip() -> Value {
    json!({
        "name": "Source",
        "startBeat": 4,
        "lengthBeats": 8,
        "clipSourceId": 7,
        "active": false,
        "notes": [{
            "pitch": 62, "start": 2.5, "length": 0.25, "velocity": 0.8,
            "mpe": {"bend": [0, 0, 0.125, 0.5], "newDimension": ["data"]},
            "futureNoteField": 19
        }],
        "controllers": [{"id": 1, "points": [{"beat": 2.5, "value": 0.25, "futureCcField": 5}]}],
        "velocityEnvelope": [{"beat": 2, "value": 0.7}, {"beat": 3, "value": 1}],
        "volumeEnvelope": [
            {"beat": 0, "value": 0.2},
            {"beat": 2.5, "value": 0.4, "futurePointField": true},
            {"beat": 3, "value": 0.5, "curve": 0.5},
            {"beat": 8, "value": 1}
        ],
        "loop": {"begin": 2, "end": 4, "offset": -0.5, "futureLoopField": "data"},
        "futureClipField": {"opaque": [1, 2]}
    })
}

#[test]
fn copy_paste_survives_source_track_deletion_with_full_midi_data_and_fresh_ids() {
    let original = midi_clip();
    let mut session = fixture(json!([{"type": 1, "midiClips": [original]}, {"type": 1}]));
    let source_track = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let source = session.clip_id(source_track, ClipKind::Midi, 0).unwrap();
    let source_note = session.note_id(source, 0).unwrap();
    let clipboard = session.copy_clip(source).unwrap();
    assert_eq!(clipboard.source_track(), source_track);
    assert_eq!(clipboard.kind(), ClipKind::Midi);
    assert_eq!(clipboard.name(), Some("Source"));
    assert_eq!(clipboard.start_beat(), 4.);

    apply(
        &mut session,
        &[Command::DeleteTrack {
            track: source_track,
        }],
    );
    let paste = Command::PasteClip {
        track: destination,
        start_beat: 16.,
        clip: clipboard,
    };
    assert!(serde_json::to_value(&paste).is_err());
    apply(&mut session, &[paste]);
    let posted = session.clip_id(destination, ClipKind::Midi, 0).unwrap();
    let posted_note = session.note_id(posted, 0).unwrap();
    assert_ne!(source, posted);
    assert_ne!(source_note, posted_note);
    let mut expected = original.clone();
    expected.as_object_mut().unwrap().remove("clipSourceId");
    expected["startBeat"] = json!(16.);
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0],
        expected
    );

    session.undo(session.stamp()).unwrap();
    assert!(session.clip_id(destination, ClipKind::Midi, 0).is_none());
    assert!(session.track_index(source_track).is_none());
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.clip_id(destination, ClipKind::Midi, 0),
        Some(posted)
    );
    assert_eq!(session.note_id(posted, 0), Some(posted_note));
}

#[test]
fn invalid_clipboard_batch_keeps_redo_and_rejects_another_generation() {
    let mut original = midi_clip();
    original["notes"][0]["articulation"] = json!(3);
    let mut session = fixture(json!([
        {"type": 1, "articulationMap": {"articulations": [{"id": 3}]}, "midiClips": [original]},
        {"type": 1},
        {"type": 0}
    ]));
    let first = session.track_id(0).unwrap();
    let midi = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let clip = session.clip_id(first, ClipKind::Midi, 0).unwrap();
    let clipboard = session.copy_clip(clip).unwrap();
    apply(&mut session, &[Command::SetTempo { bpm: 155. }]);
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    for track in [midi, audio] {
        assert!(
            session
                .apply(
                    stamp,
                    &[
                        Command::DeleteClip { clip },
                        Command::PasteClip {
                            track,
                            start_beat: 8.,
                            clip: clipboard.clone()
                        },
                    ]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
    }
    session.replace(session.document().clone());
    let new_track = session.track_id(0).unwrap();
    let new_stamp = session.stamp();
    assert!(
        session
            .apply(
                new_stamp,
                &[Command::PasteClip {
                    track: new_track,
                    start_beat: 8.,
                    clip: clipboard,
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), new_stamp);
    assert!(!session.can_undo());
}

#[test]
fn middle_occurrence_preserves_source_lanes_and_slices_placement_volume() {
    let original = midi_clip();
    let mut peer = original.clone();
    peer["startBeat"] = json!(32);
    let mut session = fixture(json!([{"type": 1, "midiClips": [original, peer]}]));
    let track = session.track_id(0).unwrap();
    let source = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let source_note = session.note_id(source, 0).unwrap();
    let peer_id = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let before = session.document().manifest().clone();
    apply(
        &mut session,
        &[Command::MakeMidiLoopOccurrenceUnique {
            clip: source,
            at_beat: 7.,
        }],
    );

    let clips = session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 4);
    assert_eq!(clips[3], peer);
    for (index, (start, length, offset)) in [(4., 2.5, -0.5), (6.5, 2., 0.), (8.5, 3.5, 0.)]
        .into_iter()
        .enumerate()
    {
        let clip = &clips[index];
        assert_eq!(clip["startBeat"].as_f64(), Some(start));
        assert_eq!(clip["lengthBeats"].as_f64(), Some(length));
        assert_eq!(clip["loop"]["offset"].as_f64(), Some(offset));
        for field in [
            "notes",
            "active",
            "controllers",
            "velocityEnvelope",
            "futureClipField",
        ] {
            assert_eq!(clip[field], original[field]);
        }
        assert_eq!(
            clip["loop"]["futureLoopField"],
            original["loop"]["futureLoopField"]
        );
        assert_eq!(clip["clipSourceId"].as_u64(), (index != 1).then_some(7));
    }
    let isolated = &clips[1]["volumeEnvelope"];
    assert_eq!(isolated[0]["beat"], 0.);
    assert_eq!(isolated[0]["futurePointField"], true);
    assert_eq!(isolated[1]["beat"], 0.5);
    assert_eq!(isolated[1]["curve"], 0.15);
    let cut_value = 0.5 + 0.5 * (-1.2_f64).exp_m1() / (-4.0_f64).exp_m1();
    assert!((isolated[2]["value"].as_f64().unwrap() - cut_value).abs() < 1e-12);
    assert_eq!(isolated[2]["value"], clips[2]["volumeEnvelope"][0]["value"]);

    let isolated_id = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    assert_ne!(isolated_id, source);
    assert_eq!(session.note_id(source, 0), Some(source_note));
    assert_eq!(session.clip_id(track, ClipKind::Midi, 3), Some(peer_id));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Midi, 1), Some(isolated_id));
    let note = session.note_id(isolated_id, 0).unwrap();
    apply(&mut session, &[Command::SetNotePitch { note, pitch: 67 }]);
    let clips = &session.document().manifest()["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["notes"][0]["pitch"], 62);
    assert_eq!(clips[1]["notes"][0]["pitch"], 67);
    assert_eq!(clips[2]["notes"][0]["pitch"], 62);
    assert_eq!(clips[3]["notes"][0]["pitch"], 62);
}

#[test]
fn first_and_last_partial_occurrences_keep_phase_and_link_other_material() {
    let mut original = midi_clip();
    original.as_object_mut().unwrap().remove("clipSourceId");
    original["loop"]["offset"] = json!(2.5);
    original["lengthBeats"] = json!(4);
    let mut session = fixture(json!([{"type": 1, "midiClips": [original]}]));
    let track = session.track_id(0).unwrap();
    let source = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    apply(
        &mut session,
        &[Command::MakeMidiLoopOccurrenceUnique {
            clip: source,
            at_beat: 6.,
        }],
    );
    let list = session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    let shared = list[0]["clipSourceId"].as_u64().unwrap();
    assert_eq!(list[0]["lengthBeats"], 1.5);
    assert_eq!(list[0]["loop"]["offset"], 2.5);
    assert!(list[1]["clipSourceId"].is_null());
    assert_eq!(list[2]["clipSourceId"], shared);
    assert_eq!(list[2]["lengthBeats"], 0.5);
    let first = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let last = session.clip_id(track, ClipKind::Midi, 2).unwrap();
    apply(
        &mut session,
        &[
            Command::MakeMidiLoopOccurrenceUnique {
                clip: first,
                at_beat: 4.3,
            },
            Command::MakeMidiLoopOccurrenceUnique {
                clip: last,
                at_beat: 7.9,
            },
        ],
    );
    let list = session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0]["loop"]["offset"], 0.5);
    assert_eq!(list[2]["loop"]["offset"], 0.);
    assert!(list.iter().all(|clip| clip["clipSourceId"].is_null()));
}

#[test]
fn failed_occurrence_batch_leaves_project_revision_and_redo_in_place() {
    let original = midi_clip();
    let mut session = fixture(json!([{"type": 1, "midiClips": [original]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    apply(&mut session, &[Command::SetTempo { bpm: 160. }]);
    session.undo(session.stamp()).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    for beat in [3.99, 12., f64::NAN] {
        assert!(
            session
                .apply(
                    stamp,
                    &[
                        Command::SetTempo { bpm: 180. },
                        Command::MakeMidiLoopOccurrenceUnique {
                            clip,
                            at_beat: beat
                        },
                    ]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
    }
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ndms-clipboard-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn paste_recovers_only_the_exact_sample_grant_after_undoing_import() {
    let root = Scratch::new();
    let wav = root.0.join("selected.wav");
    let sibling = root.0.join("different.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.; 2]; 128],
    }
    .write_wav_with_channels(&wav, 1)
    .unwrap();
    fs::copy(&wav, &sibling).unwrap();
    let wav = wav.canonicalize().unwrap();
    let sibling = sibling.canonicalize().unwrap();
    let mut session = fixture(json!([{"type": 0}]));
    let track = session.track_id(0).unwrap();
    session
        .import_audio_named(session.stamp(), track, 1., &root.0, &wav, "Selected")
        .unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let clipboard = session.copy_clip(clip).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(
        session
            .document()
            .resolve_sample(wav.to_str().unwrap())
            .is_err()
    );

    apply(
        &mut session,
        &[Command::PasteClip {
            track,
            start_beat: 6.,
            clip: clipboard.clone(),
        }],
    );
    let inserted = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    assert_ne!(inserted, clip);
    let audio = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(audio["name"], "Selected");
    assert_eq!(audio["startBeat"], 6.);
    assert_eq!(
        session
            .document()
            .resolve_sample(audio["sample"].as_str().unwrap())
            .unwrap(),
        wav
    );
    assert!(
        session
            .document()
            .resolve_sample(sibling.to_str().unwrap())
            .is_err()
    );
    session.undo(session.stamp()).unwrap();
    assert!(
        session
            .document()
            .resolve_sample(wav.to_str().unwrap())
            .is_err()
    );
    fs::remove_file(&wav).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&sibling, &wav).unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::PasteClip {
                    track,
                    start_beat: 6.,
                    clip: clipboard
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert!(session.can_redo());
}

#[test]
fn paste_cannot_regrant_a_replaced_import_even_after_undo() {
    for undo in [false, true] {
        let root = Scratch::new();
        let wav = root.0.join("staged.wav");
        let other = root.0.join("other.wav");
        for (path, value) in [(&wav, 0.25), (&other, 0.75)] {
            Audio {
                sample_rate: 48_000,
                frames: vec![[value; 2]; 128],
            }
            .write_wav(path)
            .unwrap();
        }
        let mut session = fixture(json!([{"type": 0}]));
        let track = session.track_id(0).unwrap();
        session
            .import_audio_named(session.stamp(), track, 1., &root.0, &wav, "Selected")
            .unwrap();
        let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let paste = Command::PasteClip {
            track,
            start_beat: 6.,
            clip: session.copy_clip(clip).unwrap(),
        };
        if undo {
            session.undo(session.stamp()).unwrap();
        }
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        fs::remove_file(&wav).unwrap();
        fs::rename(other, &wav).unwrap();
        assert!(session.apply(stamp, &[paste]).is_err(), "undo={undo}");
        assert_eq!(session.stamp(), stamp);
        assert_eq!(*session.document().manifest(), original);
        assert_eq!(session.can_redo(), undo);
        let canonical = wav.canonicalize().unwrap();
        assert!(
            session
                .document()
                .resolve_sample(canonical.to_str().unwrap())
                .is_err()
        );
    }
}

#[test]
fn paste_remaps_a_copied_audio_take_after_the_source_track_was_deleted() {
    let root = Scratch::new();
    let wav = root.0.join("take.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.; 2]; 128],
    }
    .write_wav_with_channels(&wav, 1)
    .unwrap();
    let wav = wav.canonicalize().unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&root.0, &wav)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    let take = json!({"id": 1, "group": 1, "number": 2, "originBeat": 3, "sample": wav, "futureTakeField": true});
    let audio = json!({"sample": wav, "startBeat": 4, "takeId": 1, "lengthFrames": 32, "active": true,
        "sourceOffsetFrames": 16, "fadeOut": 4, "gain": 0.5, "futureClipField": "keep"});
    manifest["tracks"] = json!([
        {"type": 0, "takes": [take], "audioClips": [audio]},
        {"type": 0, "takes": [take]}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let source_track = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let id = session.clip_id(source_track, ClipKind::Audio, 0).unwrap();
    let clipboard = session.copy_clip(id).unwrap();
    apply(
        &mut session,
        &[Command::DeleteTrack {
            track: source_track,
        }],
    );
    apply(
        &mut session,
        &[Command::PasteClip {
            track: destination,
            start_beat: 8.,
            clip: clipboard,
        }],
    );
    let track = &session.document().manifest()["tracks"][0];
    let mut expected_take = take.clone();
    expected_take["id"] = json!(2);
    expected_take["group"] = json!(2);
    expected_take["originBeat"] = json!(7.);
    let mut expected_audio = audio.clone();
    expected_audio["startBeat"] = json!(8.);
    expected_audio["takeId"] = json!(2);
    assert_eq!(track["takes"], json!([take, expected_take]));
    assert_eq!(track["audioClips"], json!([expected_audio]));
    session.undo(session.stamp()).unwrap();
    let track = &session.document().manifest()["tracks"][0];
    assert!(track["audioClips"].is_null());
    assert_eq!(track["takes"], json!([take]));
}

#[test]
fn changed_stem_after_preview_prevents_all_four_tracks_from_committing() {
    let mut session = fixture(json!([{"type":0, "audioClips":[
        {"sample":"source.wav","startBeat":0,"lengthFrames":64,"active":true}
    ]}]));
    let initial = session.document().manifest().clone();
    let stamp = session.stamp();
    let work = session
        .prepare_audio_clip_analysis(stamp, session.track_id(0).unwrap(), 0)
        .unwrap();
    let stems = std::array::from_fn(|_| {
        ndms_project::PreparedAudio::stage(
            std::sync::Arc::new(Audio {
                sample_rate: 48_000,
                frames: vec![[0.125; 2]; 64],
            }),
            2,
        )
        .unwrap()
        .streamed()
        .unwrap()
    });
    let paths = stems.each_ref().map(|asset| asset.path().to_owned());
    let preview = work.prepare_stems(stems).unwrap();
    fs::write(&paths[2], b"truncated").unwrap();
    assert!(preview.commit(&mut session).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &initial);
    assert!(!session.can_undo());
    assert!(paths.iter().all(|path| !path.exists()));
}

#[test]
fn separated_take_stems_can_be_copied_without_changing_the_source_comp() {
    use ndms_project::PreparedAudio;
    use ndms_session::AudioAnalysisReceipt;
    use std::sync::Arc;

    let audio = Arc::new(Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 128],
    });
    let sample = PreparedAudio::stage(audio.clone(), 2).unwrap();
    let doc = ProjectDocument::new()
        .with_prepared_audio_asset(sample.clone())
        .unwrap();
    let path = sample.path();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0,
         "takes": [{"id": 7, "group": 1, "sample": path},
                   {"id": 9, "group": 1, "sample": path}],
         "audioClips": [
            {"sample": path, "startBeat": 4, "takeId": 7, "lengthFrames": 64, "active": true, "joinedEdges": 2},
            {"sample": path, "startBeat": 4.0026666667, "takeId": 9, "lengthFrames": 64, "active": true, "joinedEdges": 1}
         ]},
        {"type": 0, "name": "Paste destination"}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let initial = session.document().manifest().clone();
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let work = session
        .prepare_audio_clip_analysis(session.stamp(), source, 0)
        .unwrap();
    let stems = std::array::from_fn(|_| {
        PreparedAudio::stage(audio.clone(), 2)
            .unwrap()
            .streamed()
            .unwrap()
    });
    let result = work.prepare_stems(stems).unwrap();
    let AudioAnalysisReceipt::Stems { tracks, .. } = result.receipt() else {
        unreachable!()
    };
    result.commit(&mut session).unwrap();

    let comp = &session.document().manifest()["tracks"][0];
    assert_eq!(comp["takes"], initial["tracks"][0]["takes"]);
    assert_eq!(comp["audioClips"][0]["takeId"], 7);
    assert_eq!(comp["audioClips"][0]["active"], false);
    assert_eq!(comp["audioClips"][1], initial["tracks"][0]["audioClips"][1]);
    let clip = session.clip_id(tracks[0], ClipKind::Audio, 0).unwrap();
    let clipboard = session.copy_clip(clip).unwrap();
    let stem = &session.document().manifest()["tracks"][2]["audioClips"][0];
    assert!(stem["takeId"].is_null());
    apply(
        &mut session,
        &[Command::PasteClip {
            track: destination,
            start_beat: 8.0,
            clip: clipboard,
        }],
    );
    let destination_index = session.track_index(destination).unwrap();
    let pasted = &session.document().manifest()["tracks"][destination_index];
    assert_eq!(pasted["audioClips"][0]["startBeat"], 8.0);
    assert!(pasted["audioClips"][0]["takeId"].is_null());
    assert!(pasted["takes"].is_null());

    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &initial);
}

#[test]
fn range_cut_preserves_remainder_ids_and_moves_only_covered_automation() {
    let note = |pitch, start: f64| {
        json!({
            "pitch":pitch, "start":start, "length":0.5, "velocity":0.8,
            "mpe":{"pressure":[0,0.25]}, "futureNoteField":19
        })
    };
    let lane = json!({"target":0,"points":[
        {"beat":1,"value":0.2},{"beat":3,"value":0.4,"curve":0.5,"extra":true},
        {"beat":5,"value":0.6},{"beat":7,"value":0.8}
    ]});
    let source = json!({
        "startBeat":0,"lengthBeats":8,"name":"Range","active":true,"clipSourceId":17,
        "notes":[note(60,1.),note(62,3.),note(65,6.),note(64,7.)]
    });
    let mut peer = source.clone();
    peer["startBeat"] = json!(32);
    let mut session = fixture(json!([{"type":1,"midiClips":[source,peer],"automation":[lane]}]));
    let track = session.track_id(0).unwrap();
    let id = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let first_note = session.note_id(id, 0).unwrap();
    let kept_note = session.note_id(id, 2).unwrap();
    let peer_id = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let saved = session.copy_arrangement_range(&[track], [2., 6.]).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    let carve = |cut| Command::CarveClipRange {
        tracks: vec![track],
        bounds: [2., 6.],
        cut,
        manual_tempo: None,
    };
    apply(&mut session, &[carve(false)]);
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["automation"][0], lane);
    assert_eq!(row["midiClips"][0]["lengthBeats"], 2.);
    assert_eq!(row["midiClips"][1]["startBeat"], 6.);
    assert_eq!(row["midiClips"][1]["notes"][0]["start"], 0.);
    assert_eq!(row["midiClips"][2], peer);
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), Some(id));
    assert_eq!(session.note_id(id, 0), Some(first_note));
    let right = session.clip_id(track, ClipKind::Midi, 1).unwrap();
    assert_ne!(right, id);
    assert_eq!(session.note_id(right, 0), Some(kept_note));
    assert_eq!(session.clip_id(track, ClipKind::Midi, 2), Some(peer_id));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    apply(&mut session, &[carve(true)]);
    let cut = session.document().manifest().clone();
    assert_eq!(
        cut["tracks"][0]["automation"][0]["points"],
        json!([
            {"beat":1,"value":0.2},{"beat":7,"value":0.8}
        ])
    );
    apply(
        &mut session,
        &[Command::PasteClipRange {
            clips: vec![(track, 20., saved[0].clone())],
            manual_tempo: None,
        }],
    );
    let row = &session.document().manifest()["tracks"][0];
    let posted = &row["midiClips"][3];
    assert_eq!(posted["startBeat"], 20.);
    assert_eq!(posted["lengthBeats"], 4.);
    assert_eq!(posted["notes"], json!([note(62, 1.)]));
    assert!(posted["clipSourceId"].is_null());
    assert_eq!(
        row["automation"][0]["points"][2],
        json!({"beat":21.,"value":0.4,"curve":0.5,"extra":true})
    );
    assert_eq!(
        row["automation"][0]["points"][3],
        json!({"beat":23.,"value":0.6})
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &cut);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn range_paste_overwrites_only_the_slice_landing_after_source_deletion() {
    let mut session = fixture(json!([
        {"type":1,"midiClips":[{"startBeat":4,"lengthBeats":4,"name":"Lift","active":true}]},
        {"type":1,"midiClips":[{"startBeat":0,"lengthBeats":24,"active":true}]}
    ]));
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let saved = session.copy_arrangement_range(&[source], [2., 6.]).unwrap();
    apply(&mut session, &[Command::DeleteTrack { track: source }]);
    let before = session.document().manifest().clone();
    apply(
        &mut session,
        &[Command::PasteClipRange {
            clips: vec![(target, 18., saved[0].clone())],
            manual_tempo: None,
        }],
    );
    let clips = session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(
        clips
            .iter()
            .map(|clip| (
                clip["startBeat"].as_f64().unwrap(),
                clip["lengthBeats"].as_f64().unwrap()
            ))
            .collect::<Vec<_>>(),
        [(0., 18.), (20., 4.), (18., 2.)]
    );
    assert_eq!(clips[2]["name"], "Lift");
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn reversed_audio_range_keeps_exact_source_frames_and_authored_outer_fades() {
    let root = Scratch::new();
    let canonical = root.0.canonicalize().unwrap();
    let wav = canonical.join("backward.wav");
    let channel = |i: usize| ((i % 59) as f32 / 59. - 0.5) * 0.4;
    Audio {
        sample_rate: 8_000,
        frames: (0..9_000).map(|i| [channel(i); 2]).collect(),
    }
    .write_wav_with_channels(&wav, 1)
    .unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&canonical, &wav)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "sample":wav,"startBeat":0,"sourceOffsetFrames":100,"lengthFrames":8000,
        "reversed":true,"active":true,"adsr":{
            "attack":0.125,"attackCurve":0.25,"sustain":1.0,"release":0.125,"releaseCurve":-0.5
        }
    }]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let render = |document: &ProjectDocument| {
        ndms_engine::Renderer::prepare(document, 8_000)
            .unwrap()
            .render(8_000, 127)
            .unwrap()
            .frames
    };
    let before = render(session.document());
    let saved = session
        .copy_arrangement_range(&[track], [0.5, 1.5])
        .unwrap();
    apply(
        &mut session,
        &[Command::CarveClipRange {
            tracks: vec![track],
            bounds: [0.5, 1.5],
            cut: true,
            manual_tempo: None,
        }],
    );
    let after = render(session.document());
    let edge_fade = 24; // 3 ms at the rendered 8 kHz.
    assert!(
        before[..2_000 - edge_fade] == after[..2_000 - edge_fade],
        "the left side changed"
    );
    assert!(after[2_000..6_000].iter().all(|frame| *frame == [0.; 2]));
    assert!(
        before[6_000 + edge_fade..] == after[6_000 + edge_fade..],
        "the right side changed"
    );
    let clips = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[0]["sourceOffsetFrames"], 6100.);
    assert_eq!(clips[0]["lengthFrames"], 2000);
    assert_eq!(clips[0]["adsr"]["attackCurve"], 0.25);
    assert_eq!(clips[0]["adsr"]["release"], 0.);
    assert_eq!(clips[1]["sourceOffsetFrames"], 100);
    assert_eq!(clips[1]["lengthFrames"], 2000);
    assert_eq!(clips[1]["adsr"]["attack"], 0.);
    assert_eq!(clips[1]["adsr"]["releaseCurve"], -0.5);
    apply(
        &mut session,
        &[Command::PasteClipRange {
            clips: vec![(track, 0.5, saved[0].clone())],
            manual_tempo: None,
        }],
    );
    let pasted = render(session.document());
    let body = 2_000 + edge_fade..6_000 - edge_fade;
    assert!(
        pasted[body.clone()] == before[body],
        "pasting back changed the source PCM"
    );
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][2];
    assert_eq!(clip["sourceOffsetFrames"], 2100.);
    assert_eq!(clip["lengthFrames"], 4000);
}

#[test]
fn range_paste_preflights_identical_devices_with_different_identities() {
    use ndms_session::{AutomationPoint, AutomationTarget, DeviceKind};

    let mut session = fixture(json!([{
        "type":1, "midiClips":[{"startBeat":0,"lengthBeats":8,"active":true}]
    }]));
    let track = session.track_id(0).unwrap();
    for index in 0..2 {
        apply(
            &mut session,
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
                index,
            }],
        );
    }
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    apply(
        &mut session,
        &[Command::SetAutomationPoint {
            target: AutomationTarget::Device { device, param: 0 },
            beat: 3.,
            point: Some(AutomationPoint {
                value: 0.5,
                curve: 0.,
            }),
        }],
    );
    let clipboard = session.copy_arrangement_range(&[track], [2., 6.]).unwrap();
    let paste = Command::PasteClipRange {
        clips: vec![(track, 12., clipboard[0].clone())],
        manual_tempo: None,
    };
    session
        .preview(session.stamp(), std::slice::from_ref(&paste))
        .unwrap();
    let devices = session.document().manifest()["tracks"][0]["devices"].clone();
    apply(&mut session, &[Command::MoveDevice { device, index: 1 }]);
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert_eq!(before["tracks"][0]["devices"], devices);
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(device));
    assert!(session.apply(stamp, &[paste]).is_err());
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn arrangement_snapshots_fill_slots_in_time_order_and_keep_the_slots_own_rules() {
    let mut late = midi_clip();
    late["name"] = json!("Late");
    late["startBeat"] = json!(20);
    let mut session = fixture(json!([
        {"type": 1, "midiClips": [late, midi_clip()],
         "sessionSlots": [{"scene": 7, "name": "Old", "lengthBeats": 1, "notes": []}],
         "sessionTakeLengths": [{"scene": 7, "mode": 1, "bars": 0, "beats": 0}],
         "sessionNoStop": [7]},
        {"type": 0}
    ]));
    let track = session.track_id(0).unwrap();
    let audio = session.track_id(1).unwrap();
    let clips = [0, 1].map(|index| {
        let id = session.clip_id(track, ClipKind::Midi, index).unwrap();
        session.copy_clip(id).unwrap()
    });
    let remove = [0, 1].map(|index| Command::DeleteClip {
        clip: session.clip_id(track, ClipKind::Midi, index).unwrap(),
    });
    apply(&mut session, &remove);
    let before = session.document().manifest().clone();

    let paste = |scene| Command::PasteClipsToSession {
        clips: clips.iter().map(|clip| (track, clip.clone())).collect(),
        scene,
        bpm: 120.,
    };
    apply(&mut session, &[paste(7)]);
    let after = session.document().manifest().clone();
    assert_eq!(after["sceneCount"], 9);
    let slots = after["tracks"][0]["sessionSlots"].as_array().unwrap();
    assert_eq!(slots.len(), 2);
    let mut expected = midi_clip();
    for key in ["startBeat", "clipSourceId", "active", "loop"] {
        expected.as_object_mut().unwrap().remove(key);
    }
    expected["scene"] = json!(7);
    assert_eq!(slots[0], expected, "the earlier clip replaces the old slot");
    assert_eq!(
        (&slots[1]["scene"], &slots[1]["name"]),
        (&json!(8), &json!("Late"))
    );
    assert_eq!(
        after["tracks"][0]["sessionTakeLengths"],
        before["tracks"][0]["sessionTakeLengths"]
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);

    let stamp = session.stamp();
    let mismatched = Command::PasteClipsToSession {
        clips: vec![(audio, clips[0].clone())],
        scene: 0,
        bpm: 120.,
    };
    assert!(session.apply(stamp, &[mismatched]).is_err());
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn an_audio_take_pasted_into_another_tracks_slot_plays_without_its_take_lane() {
    let root = Scratch::new();
    let wav = root.0.join("take.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.; 2]; 48_000],
    }
    .write_wav_with_channels(&wav, 1)
    .unwrap();
    let wav = wav.canonicalize().unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&root.0, &wav)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0, "takes": [{"id": 1, "group": 1, "number": 1, "originBeat": 4, "sample": wav}],
         "audioClips": [{"sample": wav, "startBeat": 4, "takeId": 1, "lengthFrames": 24_000,
            "sourceOffsetFrames": 16, "gain": 0.5, "active": true}]},
        {"type": 0}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let [own, other] = [0, 1].map(|index| session.track_id(index).unwrap());
    let id = session.clip_id(own, ClipKind::Audio, 0).unwrap();
    let clip = session.copy_clip(id).unwrap();
    apply(
        &mut session,
        &[Command::PasteClipsToSession {
            clips: vec![(own, clip.clone()), (other, clip)],
            scene: 2,
            bpm: 120.,
        }],
    );
    let tracks = &session.document().manifest()["tracks"];
    let slot = |track: usize| &tracks[track]["sessionSlots"][0];
    assert_eq!(slot(0)["audio"]["takeId"], 1);
    assert!(slot(1)["audio"]["takeId"].is_null());
    for track in [0, 1] {
        assert_eq!(slot(track)["lengthBeats"], 1.);
        assert_eq!(slot(track)["audio"]["sample"], json!(wav));
        assert_eq!(slot(track)["audio"]["sourceOffsetFrames"], 16);
    }

    apply(
        &mut session,
        &[Command::PasteSessionSlots {
            slots: vec![(own, 2, other)],
            start_beat: 2.,
            move_slots: true,
        }],
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["sessionSlots"], json!([]));
    let landed = &tracks[1]["audioClips"][0];
    assert_eq!(landed["startBeat"], 2.);
    assert!(landed["takeId"].is_null());
}

#[test]
fn a_slot_pasted_over_a_clip_lands_after_it() {
    let slot = json!({"scene": 0, "name": "Loop", "lengthBeats": 2, "notes": []});
    let mut session = fixture(json!([
        {"type": 1, "sessionSlots": [slot]},
        {"type": 1, "midiClips": [
            {"startBeat": 4, "lengthBeats": 3, "notes": []},
            {"startBeat": 0, "lengthBeats": 4, "notes": []},
            {"startBeat": 8, "lengthBeats": 1, "notes": []}
        ]}
    ]));
    let before = session.document().manifest().clone();
    let [source, track] = [0, 1].map(|index| session.track_id(index).unwrap());
    apply(
        &mut session,
        &[Command::PasteSessionSlots {
            slots: vec![(source, 0, track)],
            start_beat: 1.,
            move_slots: false,
        }],
    );
    let after = session.document().manifest();
    let landed = &after["tracks"][1]["midiClips"][3];
    assert_eq!(
        (&landed["startBeat"], &landed["name"]),
        (&json!(9.), &json!("Loop"))
    );
    assert_eq!(after["tracks"][0], before["tracks"][0]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

/// One second of audio takes one beat at 60 BPM and two at 120.
#[test]
fn a_pasted_block_keeps_moving_while_the_tempo_stretches_it_into_a_clip() {
    let root = Scratch::new();
    let wav = root.0.join("second.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.; 2]; 48_000],
    }
    .write_wav_with_channels(&wav, 1)
    .unwrap();
    let wav = wav.canonicalize().unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&root.0, &wav)
        .unwrap();
    let audio = |start: f64| json!({"sample": wav, "startBeat": start, "active": true});
    let mut manifest = doc.manifest().clone();
    manifest["master"]["automation"] = json!([{"target": 6, "points": [
        {"beat": 0, "value": 60}, {"beat": 4, "value": 60},
        {"beat": 4, "value": 120}, {"beat": 40, "value": 120}
    ]}]);
    manifest["tracks"] = json!([
        {"type": 0, "audioClips": [audio(0.), audio(3.), audio(5.5)]},
        {"type": 1, "midiClips": [{"startBeat": 1, "lengthBeats": 1, "notes": []}]}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let [audio, midi] = [0, 1].map(|index| session.track_id(index).unwrap());
    let copy = |track, kind| {
        let clip = session.clip_id(track, kind, 0).unwrap();
        session.copy_clip(clip).unwrap()
    };
    let clips = vec![
        (audio, 2.5, copy(audio, ClipKind::Audio)),
        (midi, 3.5, copy(midi, ClipKind::Midi)),
    ];
    apply(&mut session, &[Command::PasteClipBlock { clips }]);
    // From beat 4 the audio lasts two beats, so it meets the clip at 5.5 as well.
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["audioClips"][3]["startBeat"], 7.5);
    assert_eq!(tracks[1]["midiClips"][1]["startBeat"], 8.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
