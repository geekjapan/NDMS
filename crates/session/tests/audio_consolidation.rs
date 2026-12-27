// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession, SessionError};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const CUT_IN: usize = 2_400;
const CUT_OUT: usize = 12_000;

fn signal(channel: usize, frame: usize) -> f32 {
    (frame % 83) as f32 / if channel == 0 { 250. } else { -500. }
}

fn fixture(directory: &std::path::Path) -> ProjectSession {
    let source = directory.join("Source.nota");
    fs::create_dir_all(source.join("samples")).unwrap();
    for (name, rate) in [("a.wav", RATE / 2), ("b.wav", RATE)] {
        Audio {
            sample_rate: rate,
            frames: (0..6000)
                .map(|frame| [signal(0, frame), signal(1, frame)])
                .collect(),
        }
        .write_wav(&source.join("samples").join(name))
        .unwrap();
    }
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["tracks"] = json!([{
        "type": 0, "name": "Audio", "volume": std::f32::consts::SQRT_2,
        "audioClips": [
            {"sample":"samples/b.wav","name":"Right","startBeat":0.4,"lengthFrames":4800,"gain":0.4},
            {"sample":"samples/a.wav","name":"Left","startBeat":0,"sourceOffsetFrames":800,
             "lengthFrames":4800,"pitchSemitones":12,"reversed":true,"gain":0.5},
            {"sample":"samples/b.wav","startBeat":0.12,"lengthFrames":3200,"gain":0.25,
             "volumeEnvelope":[{"beat":0,"value":0.1},{"beat":0.1,"value":0.9}],
             "panEnvelope":[{"beat":0,"value":0.5}]},
            {"sample":"samples/b.wav","startBeat":0.3,"lengthFrames":1200,"active":false}
        ]
    }]);
    fs::write(
        source.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    ProjectSession::new(ProjectDocument::open(&source).unwrap())
}

fn render(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(doc, RATE)
        .unwrap()
        .render(16_000, 257)
        .unwrap()
        .frames
}

fn clips(session: &ProjectSession) -> &[Value] {
    session.document().manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap()
}

fn command(session: &ProjectSession, start_beat: f64, end_beat: f64) -> Command {
    Command::ConsolidateClips {
        tracks: vec![session.track_id(0).unwrap()],
        start_beat,
        end_beat,
        sample_rate: RATE,
    }
}

fn assert_frame(actual: [f32; 2], expected: [f32; 2], at: usize) {
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!(
            (actual - expected).abs() < 2e-6,
            "frame {at}: expected {expected}, got {actual}",
        );
    }
}

#[test]
fn emits_stereo_pcm_and_keeps_both_source_remainders_through_undo_and_save_as() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = fixture(temp.path());
    let track = session.track_id(0).unwrap();
    let left = session.clip_id(track, ClipKind::Audio, 1).unwrap();
    let right = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let original = session.document().manifest().clone();
    let before = render(session.document());
    assert_frame(
        before[500],
        [signal(0, 5099) * 0.5, signal(1, 5099) * 0.5],
        500,
    );

    let initial = session.stamp();
    let consolidate = command(&session, 0.1, 0.5);
    session.apply(initial, &[consolidate]).unwrap();
    assert_eq!(session.stamp().revision, initial.revision + 1);
    let rows = clips(&session);
    assert_eq!(rows.len(), 3);
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(right));
    assert_eq!(rows[0]["startBeat"], 0.5);
    assert_eq!(rows[0]["sourceOffsetFrames"], 2400.);
    assert_eq!(rows[0]["lengthFrames"], 2400);
    assert_eq!(session.clip_id(track, ClipKind::Audio, 1), Some(left));
    assert_eq!(rows[1]["sourceOffsetFrames"], 3200.);
    assert_eq!(rows[1]["lengthFrames"], 2400);
    let merged = &rows[2];
    assert_eq!(merged["name"], "Left");
    assert_eq!(merged["startBeat"], 0.1);
    assert_eq!(merged["lengthFrames"], CUT_OUT - CUT_IN);
    assert!(merged["warpEnabled"].is_null());
    let backing = session
        .document()
        .resolve_sample(merged["sample"].as_str().unwrap())
        .unwrap();
    let (audio, channels) = Audio::read_with_channels(&backing).unwrap();
    assert_eq!(channels, 2);
    assert_eq!(audio.sample_rate, RATE);
    assert_eq!(audio.frames.len(), CUT_OUT - CUT_IN);
    assert!(
        audio.frames[900..2100]
            .iter()
            .any(|frame| frame[0] != 0. && frame[1] != 0.)
    );
    assert!(
        audio.frames[4000..6900]
            .iter()
            .all(|frame| *frame == [0.; 2])
    );
    for (i, frame) in audio.frames.iter().enumerate() {
        assert_frame(*frame, before[CUT_IN + i], CUT_IN + i);
    }

    let after = render(session.document());
    let fade = 144;
    for (begin, end) in [(0, CUT_IN), (CUT_IN, CUT_OUT), (CUT_OUT, 14_400)] {
        for i in begin..end {
            let edge = (i - begin).min(end - i).min(fade) as f32 / fade as f32;
            let newly_cut_edge =
                (begin != 0 && i - begin < fade) || (end != 14_400 && end - i < fade);
            let expected = before[i].map(|sample| {
                if newly_cut_edge {
                    sample * edge
                } else {
                    sample
                }
            });
            assert_frame(after[i], expected, i);
        }
    }
    assert_eq!(&after[14_400..], &before[14_400..]);

    let placed = session.clip_id(track, ClipKind::Audio, 2).unwrap();
    let destination = temp
        .path()
        .canonicalize()
        .unwrap()
        .join("Consolidated.nota");
    let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    assert_eq!(render(&reopened), after);
    session.mark_saved_as(saved).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), before);
    assert_eq!(
        rows_without_paths(session.document().manifest()),
        rows_without_paths(&original)
    );
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(right));
    assert_eq!(session.clip_id(track, ClipKind::Audio, 1), Some(left));
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Audio, 2), Some(placed));
    assert_eq!(render(session.document()), after);
}

fn rows_without_paths(doc: &Value) -> Vec<Value> {
    doc["tracks"][0]["audioClips"]
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .map(|mut clip| {
            clip.as_object_mut().unwrap().remove("sample");
            clip
        })
        .collect()
}

#[test]
fn empty_ranges_are_noops_and_an_unsupported_track_aborts_the_whole_edit() {
    let temp = tempfile::tempdir().unwrap();
    let session = fixture(temp.path());
    let mut manifest = session.document().manifest().clone();
    let mut unsupported = manifest["tracks"][0].clone();
    unsupported["audioClips"][1]["opaquePlayback"] = json!(true);
    manifest["tracks"].as_array_mut().unwrap().push(unsupported);
    let doc = session.document().with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(doc);
    let initial = session.stamp();
    let before = session.document().manifest().clone();
    let count = session.document().sample_files().count();
    let mut consolidate = command(&session, 0.1, 0.5);
    let second = session.track_id(1).unwrap();
    if let Command::ConsolidateClips { tracks, .. } = &mut consolidate {
        tracks.push(second);
    }
    assert!(matches!(
        session.apply(initial, &[consolidate]),
        Err(SessionError::InvalidEdit(_))
    ));
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.document().sample_files().count(), count);
    assert_eq!(session.stamp(), initial);
    assert!(!session.can_undo());

    let missed = command(&session, 2., 3.);
    assert_eq!(session.apply(initial, &[missed]).unwrap(), initial);
    let preview = session
        .preview(initial, &[command(&session, 0.1, 0.5)])
        .unwrap();
    session
        .apply(initial, &[Command::SetTempo { bpm: 123. }])
        .unwrap();
    assert!(matches!(
        session.commit_preview(preview),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(session.document().sample_files().count(), count);
    let current = session.stamp();
    let preview = session
        .preview(current, &[command(&session, 0.1, 0.5)])
        .unwrap();
    let sample = preview.document().manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["sample"]
        .as_str()
        .unwrap();
    fs::remove_file(preview.document().resolve_sample(sample).unwrap()).unwrap();
    assert!(matches!(
        session.commit_preview(preview),
        Err(SessionError::Project(_))
    ));
    assert_eq!(session.stamp(), current);
    assert_eq!(session.document().sample_files().count(), count);
}

#[test]
fn a_warped_bounce_keeps_neutral_markers_and_follows_tempo() {
    let temp = tempfile::tempdir().unwrap();
    let session = fixture(temp.path());
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["audioClips"] = json!([{
        "sample": "samples/b.wav", "startBeat":0.1, "lengthFrames":4_800,
        "warpEnabled":1, "warpMode":5, "warpBeats":0.2,
        "warpMarkers":[{"beat":0,"src":0},{"beat":0.2,"src":4800}]
    }]);
    let doc = session.document().with_manifest(manifest).unwrap();
    let original = render(&doc);
    let mut session = ProjectSession::new(doc);
    let consolidate = command(&session, 0.1, 0.35);
    session.apply(session.stamp(), &[consolidate]).unwrap();
    let merged = &clips(&session)[0];
    assert_eq!(merged["warpEnabled"], 1);
    assert_eq!(merged["warpMode"], 5);
    let markers = merged["warpMarkers"].as_array().unwrap();
    assert_eq!(markers.len(), 2);
    assert_eq!(markers[0], json!({"beat":0.,"src":0.}));
    assert_eq!(markers[1]["src"], 6000);
    assert!((markers[1]["beat"].as_f64().unwrap() - 0.25).abs() < f64::EPSILON);
    for (i, frame) in render(session.document()).into_iter().enumerate() {
        assert_frame(frame, original[i], i);
    }
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    let after = render(session.document());
    assert_eq!(after[4800], original[2400]);
    assert_frame(after[4802], original[2401], 4802);
    assert_frame(after[14398], original[7199], 14398);
    assert_eq!(after[14700], [0.; 2]);
}

#[test]
fn a_repitch_bounce_does_not_apply_a_tempo_ramp_twice() {
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path());
    let mut manifest = source.document().manifest().clone();
    manifest["master"]["automation"] = json!([{
        "target":6, "points":[{"beat":0, "value":120}, {"beat":1, "value":240}]
    }]);
    let mut frames = vec![[0.; 2]; 24_000];
    frames[12_000] = [0.75; 2];
    Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav(&temp.path().join("Source.nota/samples/pulse.wav"))
    .unwrap();
    manifest["tracks"][0]["audioClips"] = json!([{
        "sample": "samples/pulse.wav", "startBeat":0, "lengthFrames":24000,
        "warpEnabled":1, "warpMode":5, "warpBeats":1,
        "warpMarkers":[{"beat":0,"src":0},{"beat":1,"src":24000}]
    }]);
    let mut session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
    let peak = |doc: &ProjectDocument| {
        let pcm = render(doc);
        let (index, sample) = pcm
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a[0].total_cmp(&b[0]))
            .unwrap();
        assert!(sample[0] > 0.1);
        index
    };
    let before = peak(session.document());
    assert!((9_728..=9_734).contains(&before), "baseline {before}");
    let cmd = command(&session, 0., 1.);
    session.apply(session.stamp(), &[cmd]).unwrap();
    assert_eq!(peak(session.document()), before);
}

fn unwarped(document: ProjectDocument, sample: &std::path::Path, start: f64) -> ProjectSession {
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["tracks"] = json!([{
        "type": 0, "volume": std::f32::consts::SQRT_2,
        "audioClips": [{"sample":sample, "startBeat":start, "lengthFrames":4800}]
    }]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn streamed_bounce_uses_the_open_source_after_path_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("source.wav");
    let mut audio = Audio {
        sample_rate: RATE,
        frames: vec![[0.5; 2]; 4800],
    };
    audio.write_wav(&path).unwrap();
    let asset = ndms_project::StreamedAudio::stage_wav(fs::File::open(&path).unwrap()).unwrap();
    let sample = asset.path().to_owned();
    let mut session = unwarped(
        ProjectDocument::new().with_staged_streamed_audio(asset),
        &sample,
        0.,
    );
    fs::rename(&sample, sample.with_extension("old")).unwrap();
    audio.frames.fill([-0.5; 2]);
    audio.write_wav(&sample).unwrap();
    let before = render(session.document());
    assert!(before[1200][0] > 0.4);
    let cmd = command(&session, 0., 0.2);
    session.apply(session.stamp(), &[cmd]).unwrap();
    assert_frame(render(session.document())[1200], before[1200], 1200);
}

#[test]
fn fractional_start_does_not_interpolate_the_clip_twice() {
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path());
    let path = std::path::Path::new("samples/alternating.wav");
    Audio {
        sample_rate: RATE,
        frames: (0..4800)
            .map(|i| [if i % 2 == 0 { 1. } else { -1. }; 2])
            .collect(),
    }
    .write_wav(&temp.path().join("Source.nota").join(path))
    .unwrap();
    for start in [2400.75 / 24_000., 2400.25 / 24_000.] {
        for looped in [false, true] {
            let mut session = unwarped(source.document().clone(), path, start);
            if looped {
                let mut manifest = session.document().manifest().clone();
                manifest["tracks"][0]["audioClips"][0]["loop"] =
                    json!({"begin":0., "end":0.1, "duration":0.2});
                session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
            }
            let before = render(session.document());
            assert!((before[3000][0].abs() - 0.5).abs() < 1e-5);
            let cmd = command(&session, start, start + 0.2);
            session.apply(session.stamp(), &[cmd]).unwrap();
            let after = render(session.document());
            for i in 2700..6900 {
                assert_frame(after[i], before[i], i);
            }
        }
    }
}

#[test]
fn a_pickup_before_the_origin_can_be_kept_and_sliced() {
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path());
    let mut session = unwarped(
        source.document().clone(),
        std::path::Path::new("samples/b.wav"),
        -0.01,
    );
    let before = render(session.document());
    let stamp = session.stamp();
    let missed = command(&session, 2., 3.);
    session.apply(stamp, &[missed]).unwrap();
    assert_eq!(session.stamp(), stamp);
    let cmd = command(&session, 0., 0.1);
    session.apply(stamp, &[cmd]).unwrap();
    let rows = clips(&session);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["startBeat"], -0.01);
    assert_eq!(rows[0]["lengthFrames"], 240);
    assert_eq!(rows[1]["startBeat"], 0.1);
    assert_eq!(rows[2]["startBeat"], 0.);
    assert_frame(render(session.document())[1200], before[1200], 1200);
}
