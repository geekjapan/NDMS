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
fn paste_keeps_the_automation_spacing_past_an_audio_clips_tempo_mapped_landing() {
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
    session
        .apply(
            session.stamp(),
            &[Command::PasteClipRange {
                clips: vec![(track, 8., clip.clone())],
                manual_tempo: None,
            }],
        )
        .unwrap();
    // The clip lasts two beats at 60 BPM. Nota lands its point three beats in all the same
    // (ClipClipboardOps.cpp:148-152).
    let row = &session.document().manifest()["tracks"][0];
    assert_eq!(row["audioClips"][1]["startBeat"], 8.);
    assert_eq!(row["audioClips"][1]["lengthFrames"], 96_000);
    assert_eq!(
        row["automation"][0]["points"],
        json!([{"beat":3.,"value":0.4,"curve":0.},{"beat":11.,"value":0.4,"curve":0.}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session
        .apply(
            session.stamp(),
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
fn audio_range_automation_keeps_its_distance_when_the_landing_is_quantized() {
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
    assert!(endpoint < 9.);
    let points = row["automation"][0]["points"].as_array().unwrap();
    assert_eq!(points.len(), 2);
    assert_eq!(points[0]["beat"], 1.);
    // Nota never clamps a landed point (ClipClipboardOps.cpp:148-152).
    assert_eq!(points[1]["beat"], 9.);
    assert_eq!(points[1]["value"], 0.4);

    session.undo(session.stamp()).unwrap();
    session
        .apply(session.stamp(), &[set_point(0.999_997, 0.6)])
        .unwrap();
    let before = session.document().manifest().clone();
    session.apply(session.stamp(), &[paste(&session)]).unwrap();
    let points = &session.document().manifest()["tracks"][0]["automation"][0]["points"];
    let rows: Vec<_> = points
        .as_array()
        .unwrap()
        .iter()
        .map(|point| (point["beat"].as_f64().unwrap(), point["value"].as_f64()))
        .collect();
    assert_eq!(
        rows,
        [
            (0.999_997, Some(0.6)),
            (1., Some(0.4)),
            (8.999_997, Some(0.6)),
            (9., Some(0.4))
        ]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn drag_copy_uses_audio_duration_and_retains_original_when_linked() {
    use ndms_session::ClipKind;
    let (_dir, mut session) = fixture(
        json!({"startBeat":0,"lengthFrames":48000,"active":true}),
        json!([]),
    );
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let copy = |beat| Command::DuplicateClipBlock {
        clips: vec![(clip, track, beat)],
        linked: true,
        manual_tempo: Some(120.),
    };
    let before = session.stamp();
    assert!(session.apply_manual(before, &[copy(1.99)]).is_err());
    session.apply_manual(before, &[copy(2.)]).unwrap();
    let clips = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[1]["startBeat"], 2.);
    assert_eq!(clips[1]["lengthFrames"], 48000);
    assert!(clips[0]["clipSourceId"].as_u64().unwrap() > 0);
    assert_eq!(clips[1]["clipSourceId"], clips[0]["clipSourceId"]);
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["audioClips"][0]["clipSourceId"].is_null());
}

#[test]
fn drag_copy_protects_every_source_and_carves_stationary_clips_once() {
    use ndms_session::ClipKind;
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"midiClips":[
        {"startBeat":1.,"lengthBeats":2.,"clipSourceId":9,"notes":[]},
        {"startBeat":4.,"lengthBeats":2.,"notes":[]},
        {"startBeat":7.,"lengthBeats":8.,"notes":[]}
    ],"automation":[{"target":0,"points":[{"beat":2.,"value":0.5},{"beat":5.,"value":0.25},{"beat":8.5,"value":0.1}]}]}]);
    for linked in [true, false] {
        let mut session = ProjectSession::new(doc.clone().with_manifest(manifest.clone()).unwrap());
        let manifest = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        let a = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let b = session.clip_id(track, ClipKind::Midi, 1).unwrap();
        let copy = |first, second| Command::DuplicateClipBlock {
            clips: vec![(a, track, first), (second, track, 11.)],
            linked,
            manual_tempo: None,
        };
        let before = session.stamp();
        assert!(session.apply_manual(before, &[copy(4., b)]).is_err());
        assert!(session.apply_manual(before, &[copy(8., a)]).is_err());
        assert_eq!(session.document().manifest(), &manifest);
        session.apply_manual(before, &[copy(8., b)]).unwrap();
        let after = session.document().manifest().clone();
        let clips = after["tracks"][0]["midiClips"].as_array().unwrap();
        assert_eq!(clips.len(), 7);
        assert_eq!(
            clips
                .iter()
                .map(|clip| (
                    clip["startBeat"].as_f64().unwrap(),
                    clip["lengthBeats"].as_f64().unwrap()
                ))
                .collect::<Vec<_>>(),
            [
                (1., 2.),
                (4., 2.),
                (7., 1.),
                (10., 1.),
                (13., 2.),
                (8., 2.),
                (11., 2.)
            ]
        );
        assert_eq!(clips[0]["clipSourceId"], 9);
        if linked {
            assert_eq!(clips[5]["clipSourceId"], 9);
            assert_eq!(clips[6]["clipSourceId"], clips[1]["clipSourceId"]);
            assert_ne!(clips[6]["clipSourceId"].as_u64().unwrap(), 9);
        } else {
            assert!(clips[5]["clipSourceId"].is_null() && clips[6]["clipSourceId"].is_null());
        }
        assert_eq!(
            after["tracks"][0]["automation"][0]["points"],
            json!([
                {"beat":2.,"value":0.5},{"beat":5.,"value":0.25},{"beat":9.,"value":0.5},{"beat":12.,"value":0.25}
            ])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &manifest);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn drag_copy_transfers_device_automation_only_to_matching_layouts() {
    use ndms_session::ClipKind;
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"devices":[{"builtinKind":4}],"midiClips":[{"startBeat":2.,"lengthBeats":1.,"notes":[]}],
         "automation":[{"target":0,"points":[{"beat":2.5,"value":0.6}]},
           {"target":2,"deviceIndex":0,"paramIndex":6,"points":[{"beat":2.25,"value":1.}]}]},
        {"type":1,"devices":[{"builtinKind":4}]},
        {"type":1,"devices":[]},
        {"type":0}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let source = session.track_id(0).unwrap();
    let id = session.clip_id(source, ClipKind::Midi, 0).unwrap();
    let copy = |track| Command::DuplicateClipBlock {
        clips: vec![(id, track, 1.)],
        linked: false,
        manual_tempo: None,
    };
    for row in [3, 1, 2] {
        let track = session.track_id(row).unwrap();
        let result = session.apply_manual(session.stamp(), &[copy(track)]);
        if row == 3 {
            assert!(result.is_err());
            continue;
        }
        result.unwrap();
        let lanes = &session.document().manifest()["tracks"][row]["automation"];
        assert_eq!(lanes[0]["points"][0]["beat"], 1.5);
        assert_eq!(
            lanes.as_array().unwrap().len(),
            if row == 1 { 2 } else { 1 }
        );
    }
}

#[test]
fn duplicate_range_carves_only_the_shortened_audio_landing_when_tempo_changes() {
    let (_root, session) = fixture(
        json!({"startBeat":0,"lengthFrames":24000}),
        json!([{"target":6,"points":[{"beat":0,"value":120.},{"beat":1,"value":120.},{"beat":2,"value":60.}]}]),
    );
    let mut data = session.document().manifest().clone();
    let mut next = data["tracks"][0]["audioClips"][0].clone();
    next["startBeat"] = json!(2.);
    next["lengthFrames"] = json!(96000);
    data["tracks"][0]["audioClips"]
        .as_array_mut()
        .unwrap()
        .push(next);
    let mut session = ProjectSession::new(session.document().clone().with_manifest(data).unwrap());
    let before = session.document().manifest().clone();
    let commands = session
        .duplicate_arrangement_range(&[session.track_id(0).unwrap()], [0., 2.])
        .unwrap();
    session.apply(session.stamp(), &commands).unwrap();
    let after = session.document().manifest().clone();
    let clips = after["tracks"][0]["audioClips"].as_array().unwrap();
    assert_eq!(clips.len(), 3);
    assert_eq!(clips[1]["startBeat"], 2.5);
    assert_eq!(clips[1]["lengthFrames"], 72000);
    assert_eq!(clips[2]["startBeat"], 2.);
    assert_eq!(clips[2]["lengthFrames"], 24000);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}
