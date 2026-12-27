// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

const RATE: u32 = 48_000;

fn fixture(clip: Value, tempo: Value) -> (tempfile::TempDir, ProjectSession) {
    fixture_at(clip, tempo, RATE, 120.)
}

fn fixture_at(
    clip: Value,
    tempo: Value,
    rate: u32,
    bpm: f64,
) -> (tempfile::TempDir, ProjectSession) {
    let root = tempfile::tempdir().unwrap();
    let canonical = root.path().canonicalize().unwrap();
    let wav = canonical.join("range.wav");
    Audio {
        sample_rate: rate,
        frames: (0..96_000)
            .map(|i| [((i as f32 * 0.057).sin() * 0.3); 2])
            .collect(),
    }
    .write_wav_with_channels(&wav, 1)
    .unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&canonical, &wav)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(bpm);
    manifest["master"]["automation"] = tempo;
    let mut clip = clip;
    clip["sample"] = json!(wav);
    manifest["tracks"] = json!([{"type":0, "audioClips":[clip]}]);
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    (root, session)
}

#[test]
fn source_frame_ranges_follow_elapsed_tempo_automation() {
    let (_root, mut session) = fixture(
        json!({"startBeat":0,"sourceOffsetFrames":17,"lengthFrames":90000,"active":true}),
        json!([{"target":6,"points":[{"beat":0,"value":120.},{"beat":2,"value":60.}]}]),
    );
    let track = session.track_id(0).unwrap();
    let frame = |beat: f64| (2. * (120. / (120. - 30. * beat)).ln() * f64::from(RATE)) as u64;
    let (left, right) = (frame(0.5), frame(1.5));
    let bounds = [0.5, 1.5];
    let before = session.document().manifest().clone();
    let saved = session.copy_arrangement_range(&[track], bounds).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::CarveClipRange {
                tracks: vec![track],
                bounds,
                cut: true,
                manual_tempo: None,
            }],
        )
        .unwrap();
    let clips = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[0]["lengthFrames"], left);
    assert_eq!(
        clips[1]["sourceOffsetFrames"].as_f64(),
        Some((17 + right) as f64)
    );
    assert_eq!(clips[1]["lengthFrames"], 90_000 - right);
    session
        .apply(
            session.stamp(),
            &[Command::PasteClipRange {
                clips: vec![(track, 3., saved[0].clone())],
                manual_tempo: None,
            }],
        )
        .unwrap();
    let pasted = &session.document().manifest()["tracks"][0]["audioClips"][2];
    assert_eq!(pasted["startBeat"], 3.);
    assert_eq!(
        pasted["sourceOffsetFrames"].as_f64(),
        Some((17 + left) as f64)
    );
    assert_eq!(pasted["lengthFrames"], right - left);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn warped_range_cut_and_paste_share_the_original_stretch_clock() {
    let (_root, mut session) = fixture(
        json!({
            "lengthFrames":12000,"startBeat":0,"warpEnabled":1,"warpMode":3,
            "warpMarkers":[{"beat":0,"src":0},{"beat":1,"src":12000}],
            "reversed":true,"active":true
        }),
        json!([]),
    );
    let track = session.track_id(0).unwrap();
    let render = |document: &ProjectDocument| {
        Renderer::prepare(document, RATE)
            .unwrap()
            .render(24_000, 257)
            .unwrap()
            .frames
    };
    let before = render(session.document());
    assert!(before.iter().any(|frame| *frame != [0.; 2]));
    let bounds = [0.25, 0.75];
    let saved = session.copy_arrangement_range(&[track], bounds).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::CarveClipRange {
                tracks: vec![track],
                bounds,
                cut: true,
                manual_tempo: None,
            }],
        )
        .unwrap();
    let after = render(session.document());
    assert!(after[..6_000] == before[..6_000], "left stretch changed");
    assert!(after[6_000..18_000].iter().all(|frame| *frame == [0.; 2]));
    assert!(after[18_000..] == before[18_000..], "right stretch changed");
    session
        .apply(
            session.stamp(),
            &[Command::PasteClipRange {
                clips: vec![(track, 0.25, saved[0].clone())],
                manual_tempo: None,
            }],
        )
        .unwrap();
    assert!(
        render(session.document()) == before,
        "rejoined stretch changed"
    );
}

#[test]
fn range_cut_rejects_a_retained_clip_with_no_valid_clipboard_landing() {
    let (_root, mut session) = fixture(
        json!({
            "startBeat":4,"lengthFrames":48000,"active":true,
            "retainedTiming":{"originalStartBeat":4,"flatBpm":120,"startSeconds":1,"endSeconds":2}
        }),
        json!([]),
    );
    let track = session.track_id(0).unwrap();
    let bounds = [2., 4.];
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(session.copy_arrangement_range(&[track], bounds).is_err());
    assert!(
        session
            .apply(
                stamp,
                &[Command::CarveClipRange {
                    tracks: vec![track],
                    bounds,
                    cut: true,
                    manual_tempo: None,
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    session
        .apply(
            session.stamp(),
            &[Command::CarveClipRange {
                tracks: vec![track],
                bounds,
                cut: false,
                manual_tempo: None,
            }],
        )
        .unwrap();
    assert!(
        session.document().manifest()["tracks"][0]["audioClips"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn paste_never_writes_automation_outside_an_audio_clips_tempo_mapped_landing() {
    use ndms_session::{AutomationPoint, AutomationTarget};

    let (_root, mut session) = fixture(
        json!({"lengthFrames":96000,"active":true}),
        json!([{"target":6,"points":[
            {"beat":0,"value":120.},{"beat":4,"value":120.},{"beat":4,"value":60.}
        ]}]),
    );
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetAutomationPoint {
                target: AutomationTarget::Volume { track },
                beat: 3.,
                point: Some(AutomationPoint {
                    value: 0.4,
                    curve: 0.,
                }),
            }],
        )
        .unwrap();
    let saved = session.copy_arrangement_range(&[track], [0., 4.]).unwrap();
    let clip = saved[0].clone();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::PasteClipRange {
                    clips: vec![(track, 8., clip.clone())],
                    manual_tempo: None,
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    session
        .apply(
            stamp,
            &[Command::PasteClipRange {
                clips: vec![(track, 0., clip)],
                manual_tempo: None,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        before["tracks"][0]["automation"]
    );
}

#[test]
fn audio_range_automation_clamps_only_the_quantized_end_and_rejects_collisions() {
    use ndms_session::{AutomationPoint, AutomationTarget};

    let (_root, mut session) = fixture_at(
        json!({"lengthFrames":96000,"active":true}),
        json!([]),
        44_100,
        123.,
    );
    let track = session.track_id(0).unwrap();
    let set_point = |beat, value| Command::SetAutomationPoint {
        target: AutomationTarget::Volume { track },
        beat,
        point: Some(AutomationPoint { value, curve: 0. }),
    };
    session
        .apply(session.stamp(), &[set_point(1., 0.4)])
        .unwrap();
    let paste = |session: &ProjectSession| Command::PasteClipRange {
        clips: vec![(
            track,
            8.,
            session.copy_arrangement_range(&[track], [0., 1.]).unwrap()[0].clone(),
        )],
        manual_tempo: None,
    };
    session.apply(session.stamp(), &[paste(&session)]).unwrap();
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["audioClips"][1]["lengthFrames"], 21_512);
    let endpoint = 8. + 21_512. / 44_100. * 123. / 60.;
    let points = row["automation"][0]["points"].as_array().unwrap();
    assert_eq!(points.len(), 2);
    assert_eq!(points[0]["beat"], 1.);
    assert!((points[1]["beat"].as_f64().unwrap() - endpoint).abs() < 1e-12);
    assert_eq!(points[1]["value"], 0.4);

    session.undo(session.stamp()).unwrap();
    session
        .apply(session.stamp(), &[set_point(0.999_997, 0.6)])
        .unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[paste(&session)]).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
}
