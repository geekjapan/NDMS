// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationBreakpoint, AutomationPoint, AutomationTarget, Command, ProjectSession,
};
use serde_json::{Value, json};

const RATE: u32 = 24_000;
const START: usize = RATE as usize * 4;

fn project() -> (tempfile::TempDir, ProjectSession) {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Placement.nota");
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    let mut audio = Audio {
        sample_rate: RATE,
        frames: (0..12_000)
            .map(|i| [0.25, (i % 97) as f32 / 194.0])
            .collect(),
    };
    audio.write_wav(&bundle.join("samples/test.wav")).unwrap();
    audio.frames.reverse();
    audio.write_wav(&bundle.join("samples/loop.wav")).unwrap();
    let manifest = json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[
            {"type":0,"name":"Natural","audioClips":[
                {"sample":"samples/test.wav","startBeat":8,"lengthFrames":12000,
                 "volumeEnvelope":[{"beat":0,"value":1},{"beat":0.75,"value":0.2}],
                 "panEnvelope":[{"beat":0,"value":0},{"beat":0.5,"value":-0.75}]},
                {"sample":"samples/loop.wav","startBeat":10,"lengthFrames":12000,
                 "loop":{"begin":0.125,"end":0.625,"offset":0.25,"duration":1.5},
                 "loopTiming":{"offset":0.125,"duration":2,"fades":3},
                 "adsr":{"attack":0.25,"decay":0.125,"sustain":0.5,"release":1},"unknown":42}
            ]},
            {"type":0,"name":"Warped","audioClips":[
                {"sample":"samples/test.wav","startBeat":8,"lengthFrames":12000,
                 "warpEnabled":1,"warpMode":5,"warpBeats":1,
                 "warpMarkers":[{"src":0,"beat":0},{"src":12000,"beat":1}]}
            ]},
            {"type":1,"name":"Volt","instrument":{"kind":0},"midiClips":[
                {"startBeat":8,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":0.5}]}
            ]}
        ]
    });
    std::fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    (
        dir,
        ProjectSession::new(ProjectDocument::open(&bundle).unwrap()),
    )
}

fn samples(doc: &ProjectDocument, track: usize, offline: bool) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut tap = vec![[0.; 2]; START * 2 + RATE as usize];
    let mut output = [[0.; 2]; 257];
    for chunk in tap.chunks_mut(output.len()) {
        let block = &mut output[..chunk.len()];
        if offline {
            renderer
                .process_offline_track_tap(block, track, chunk)
                .unwrap();
        } else {
            renderer.process_track_tap(block, track, chunk).unwrap();
        }
    }
    tap
}

fn onset(pcm: &[[f32; 2]]) -> usize {
    pcm.iter().position(|frame| *frame != [0.; 2]).unwrap()
}

fn clips(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["audioClips"]
}

#[test]
fn flat_bpm_keeps_unwarped_pcm_and_moves_warped_and_midi_by_beats() {
    let (dir, mut session) = project();
    let original = session.document().manifest().clone();
    let before = samples(session.document(), 0, false);
    assert_eq!(onset(&before), START + 1);
    assert!(
        before[START + 24000..START + 42000]
            .iter()
            .any(|frame| frame[0] > 0.1)
    );
    let midi = onset(&samples(session.document(), 2, false));
    assert!((START..START + 10).contains(&midi));
    assert_eq!(onset(&samples(session.document(), 1, false)), START);

    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    let changed = session.document().manifest().clone();
    let after = samples(session.document(), 0, false);
    assert_eq!(onset(&after), START + 1);
    assert!(after == before);
    assert_eq!(clips(&session)[0]["startBeat"], 4.);
    assert_eq!(clips(&session)[0]["volumeEnvelope"][1]["beat"], 0.375);
    assert_eq!(clips(&session)[0]["panEnvelope"][1]["beat"], 0.25);
    assert_eq!(
        clips(&session)[1]["loopTiming"],
        json!({"offset":0.0625,"duration":1.0,"fades":3})
    );
    let adsr = &clips(&session)[1]["adsr"];
    assert_eq!(adsr["attack"], 0.125);
    assert_eq!(adsr["decay"], 0.0625);
    assert_eq!(adsr["sustain"], 0.5);
    assert_eq!(adsr["release"], 0.5);
    assert_eq!(
        clips(&session)[1]["loop"],
        json!({"begin":0.0625,"end":0.3125,"offset":0.125,"duration":0.75})
    );
    assert_eq!(clips(&session)[1]["unknown"], 42);
    assert_eq!(changed["tracks"][1], original["tracks"][1]);
    assert_eq!(changed["tracks"][2], original["tracks"][2]);
    assert_eq!(onset(&samples(session.document(), 1, true)), 2 * START);
    assert_eq!(onset(&samples(session.document(), 2, true)), midi + START);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    let saved = dir.path().join("Saved.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert!(samples(&reopened, 0, true) == before);
}

#[test]
fn empty_lane_changes_flat_geometry_and_a_kept_bpm_survives_unrelated_undo() {
    let (_dir, session) = project();
    let mut manifest = session.document().manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    session
        .apply(session.stamp(), &[Command::SetMasterVolume { volume: 0.5 }])
        .unwrap();
    let kept = session
        .preview_listener_edit(session.stamp(), &[Command::SetTempo { bpm: 90. }])
        .unwrap();
    session.commit_listener_edit(kept).unwrap();
    let changed = clips(&session).clone();
    assert_eq!(changed[0]["startBeat"], 6.);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    assert_eq!(clips(&session), &changed);
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 90.);
    session.redo(session.stamp()).unwrap();
    assert_eq!(clips(&session), &changed);
}

#[test]
fn manual_tempo_takeover_leaves_lane_beats_ready_to_resume() {
    let (_dir, session) = project();
    let mut manifest = session.document().manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[{"beat":0,"value":120}]}]});
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let original = clips(&session).clone();
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    assert!(session.tempo_overridden());
    assert_eq!(clips(&session), &original);
    assert_eq!(
        onset(&samples(&session.playback_document().unwrap(), 0, false)),
        2 * START + 1
    );
    session.reenable_all_automation(session.stamp()).unwrap();
    assert_eq!(clips(&session), &original);
    assert_eq!(
        onset(&samples(&session.playback_document().unwrap(), 0, false)),
        START + 1
    );
}

#[test]
fn overflowing_a_clip_time_cancels_the_whole_tempo_edit() {
    let (_dir, session) = project();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["audioClips"][1]["loopTiming"]["duration"] = json!(f64::MAX);
    let mut session =
        ProjectSession::new(session.document().with_manifest(manifest.clone()).unwrap());
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[
                    Command::SetMasterVolume { volume: 0.7 },
                    Command::SetTempo { bpm: 300. }
                ]
            )
            .is_err()
    );
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn editing_a_tempo_point_and_removing_its_lane_keep_audio_on_the_same_sample() {
    let (_dir, mut session) = project();
    let point = |value| AutomationPoint { value, curve: 0. };
    let target = AutomationTarget::Tempo;
    for (command, beat) in [
        (
            Command::SetAutomationPoint {
                target,
                beat: 0.,
                point: Some(point(60.)),
            },
            4.,
        ),
        (
            Command::EditAutomationPointAt {
                target,
                beat: 0.,
                occurrence: 0,
                point: Some((0., point(90.))),
            },
            6.,
        ),
        (
            Command::RemoveAutomationLane {
                track: None,
                index: 0,
            },
            8.,
        ),
    ] {
        let before = session.document().manifest().clone();
        session.apply(session.stamp(), &[command]).unwrap();
        assert_eq!(onset(&samples(session.document(), 0, false)), START + 1);
        assert_eq!(clips(&session)[0]["startBeat"].as_f64(), Some(beat));
        assert_eq!(clips(&session)[0]["volumeEnvelope"][1]["beat"], 0.75);
        assert_eq!(
            session.document().manifest()["tracks"][1],
            before["tracks"][1]
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(clips(&session)[0]["startBeat"].as_f64(), Some(beat));
    }
}

#[test]
fn retained_seconds_drive_the_displayed_beat_even_for_warped_audio_and_manual_override() {
    let (_dir, session) = project();
    let mut manifest = session.document().manifest().clone();
    let timing = json!({"originalStartBeat":8,"flatBpm":120,"startSeconds":4,"endSeconds":4.5});
    manifest["tracks"][1]["audioClips"][0]["retainedTiming"] = timing.clone();
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    session
        .apply_recorded_tempo(
            session.stamp(),
            vec![
                AutomationBreakpoint {
                    beat: 0.,
                    value: 120.,
                    curve: 0.,
                },
                AutomationBreakpoint {
                    beat: 2.,
                    value: 120.,
                    curve: 0.,
                },
                AutomationBreakpoint {
                    beat: 2.,
                    value: 60.,
                    curve: 0.,
                },
            ],
        )
        .unwrap();
    let check = |doc: &ProjectDocument, expected: f64| {
        let clip = &doc.manifest()["tracks"][1]["audioClips"][0];
        assert_eq!(clip["startBeat"].as_f64(), Some(expected));
        assert_eq!(clip["retainedTiming"], timing);
        assert_eq!(onset(&samples(doc, 1, true)), START);
    };
    check(session.document(), 5.);
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 90. }])
        .unwrap();
    check(&session.playback_document().unwrap(), 6.);
    session.reenable_all_automation(session.stamp()).unwrap();
    check(session.document(), 5.);
}

#[test]
fn a_frozen_print_with_only_natural_audio_keeps_its_original_playback_clock() {
    use ndms_engine::freeze_blob::FrozenState;
    let (dir, mut session) = project();
    let mut freeze = Vec::new();
    for track in 0..2 {
        let capture = Audio {
            sample_rate: RATE,
            frames: samples(session.document(), track, true),
        };
        freeze.push(Command::SetTrackFreeze {
            track: session.track_id(track).unwrap(),
            state: Some(FrozenState::capture(session.document().manifest(), capture, 0).unwrap()),
        });
    }
    session.apply(session.stamp(), &freeze).unwrap();
    let before = samples(session.document(), 0, false);
    let saved = dir.path().join("Original.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let mut on_disk = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
    on_disk
        .apply_manual(on_disk.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    let resaved = dir.path().join("Retimed.nota");
    ndms_storage::save_as(on_disk.document(), &resaved).unwrap();
    assert!(samples(&ProjectDocument::open(&resaved).unwrap(), 0, true) == before);
    let original = session.document().manifest().clone();
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    let changed = session.document().manifest().clone();
    assert_eq!(onset(&samples(session.document(), 0, false)), START + 1);
    let warped = samples(session.document(), 1, false);
    assert_eq!(onset(&warped), 2 * START - 1);
    assert_eq!(warped[2 * START - 1][0], warped[2 * START][0] / 2.);
    assert_eq!(
        changed["tracks"][1]["frozenState"],
        original["tracks"][1]["frozenState"]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 90. }])
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["frozenState"],
        changed["tracks"][0]["frozenState"]
    );
    assert_eq!(session.document().staged_plugin_states().count(), 2);
    let saved = dir.path().join("Frozen.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert!(samples(&reopened, 0, true) == before);
}

#[test]
fn a_missing_frozen_print_does_not_publish_a_partial_tempo_edit() {
    let (_dir, session) = project();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["frozenState"] = json!("plugin-states/missing.bin");
    let mut session =
        ProjectSession::new(session.document().with_manifest(manifest.clone()).unwrap());
    let stamp = session.stamp();
    assert!(
        session
            .apply_manual(stamp, &[Command::SetTempo { bpm: 60. }])
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
}

#[test]
fn a_recorded_tempo_ramp_preserves_the_unwarped_onset_in_playback_and_export() {
    let (dir, mut session) = project();
    let original = session.document().manifest().clone();
    session
        .apply_recorded_tempo(
            session.stamp(),
            vec![
                AutomationBreakpoint {
                    beat: 0.,
                    value: 110.,
                    curve: 0.75,
                },
                AutomationBreakpoint {
                    beat: 12.,
                    value: 160.,
                    curve: 0.,
                },
            ],
        )
        .unwrap();
    let beat = clips(&session)[0]["startBeat"].as_f64().unwrap();
    // TempoMap::beatAt(4) in Nota ea4778c2, with the ramp above.
    assert!((beat - 9.928387741436424).abs() < 1e-12, "{beat}");
    assert_eq!(onset(&samples(session.document(), 0, false)), START + 1);
    assert_eq!(
        session.document().manifest()["tracks"][1],
        original["tracks"][1]
    );
    assert_eq!(
        session.document().manifest()["tracks"][2],
        original["tracks"][2]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    let saved = dir.path().join("Ramp.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let doc = ProjectDocument::open(&saved).unwrap();
    assert_eq!(onset(&samples(&doc, 0, true)), START + 1);
    session
        .apply(
            session.stamp(),
            &[Command::RemoveAutomationLane {
                track: None,
                index: 0,
            }],
        )
        .unwrap();
    assert!((clips(&session)[0]["startBeat"].as_f64().unwrap() - 8.).abs() < 1e-12);
    assert_eq!(onset(&samples(session.document(), 0, false)), START + 1);
}

fn repeated_sample() -> (tempfile::TempDir, ProjectSession) {
    let (dir, session) = project();
    let root = session.document().root();
    let mut m = session.document().manifest().clone();
    m["tracks"][0]["audioClips"] = json!([
        {"sample":"samples/test.wav","clipSourceId":5,"startBeat":8,"lengthFrames":12000,
         "future":{"label":"first"}},
        {"sample":"samples/test.wav","clipSourceId":5,"startBeat":16,"lengthFrames":12000,
         "future":{"label":"second"}}
    ]);
    std::fs::write(root.join("project.json"), m.to_string()).unwrap();
    (
        dir,
        ProjectSession::new(ProjectDocument::open(root).unwrap()),
    )
}

#[test]
fn repeated_sample_keeps_opaque_clip_fields_across_saves_undo_and_reopen() {
    let (dir, mut session) = repeated_sample();
    let original = session.document().root().to_owned();
    let save = |session: &mut ProjectSession, name: &str, beats: [f64; 2]| {
        let path = dir.path().join(name);
        let saved = ndms_storage::save_as(session.document(), &path).unwrap();
        session.mark_saved_as(saved).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let rows = &reopened.manifest()["tracks"][0]["audioClips"];
        assert_eq!(rows[0]["sample"], rows[1]["sample"]);
        for (i, label) in ["first", "second"].iter().enumerate() {
            assert_eq!(rows[i]["future"], json!({"label":label}));
            assert_eq!(rows[i]["startBeat"].as_f64(), Some(beats[i]));
            assert_eq!(rows[i]["clipSourceId"], 5);
        }
        reopened
    };
    // The second clip now starts on the first clip's former beat.
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    save(&mut session, "Slow.nota", [4., 8.]);
    session.undo(session.stamp()).unwrap();
    save(&mut session, "Undone.nota", [8., 16.]);
    session.redo(session.stamp()).unwrap();
    let doc = save(&mut session, "Redone.nota", [4., 8.]);
    let mut session = ProjectSession::new(doc);
    session
        .apply(
            session.stamp(),
            &[Command::SetAutomationPoint {
                target: AutomationTarget::Tempo,
                beat: 0.,
                point: Some(AutomationPoint {
                    value: 90.,
                    curve: 0.,
                }),
            }],
        )
        .unwrap();
    save(&mut session, "Lane.nota", [6., 12.]);
    assert_eq!(
        ProjectDocument::open(&original).unwrap().manifest()["transport"]["bpm"],
        120
    );
}

#[test]
fn repeated_sample_without_proven_identity_cannot_transfer_metadata() {
    let (dir, mut session) = repeated_sample();
    let root = session.document().root().to_owned();
    let mut raw = session.document().manifest().clone();
    for i in 0..2 {
        raw["tracks"][0]["audioClips"][i]["startBeat"] = json!(i * 3 + 3);
    }
    let reject = |doc: &ProjectDocument| {
        let destination = dir.path().join("Rejected.nota");
        assert!(matches!(
            ndms_storage::save_as(doc, &destination),
            Err(ndms_storage::SaveError::Metadata(_))
        ));
        assert!(!destination.exists());
    };
    reject(&session.document().with_manifest(raw).unwrap());
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 90. }])
        .unwrap();
    let mut swapped = session.document().manifest().clone();
    swapped["tracks"][0]["audioClips"][0]["future"]["label"] = json!("second");
    swapped["tracks"][0]["audioClips"][1]["future"]["label"] = json!("first");
    reject(&session.document().with_manifest(swapped).unwrap());
    let mut outside = ProjectDocument::open(&root).unwrap().manifest().clone();
    outside["tracks"][0]["audioClips"][0]["gain"] = json!(0.25);
    std::fs::write(root.join("project.json"), outside.to_string()).unwrap();
    reject(session.document());
    assert_eq!(ProjectDocument::open(&root).unwrap().manifest(), &outside);
}

#[test]
fn distinct_sample_paths_that_merge_on_save_still_identify_each_placement() {
    let (dir, session) = project();
    let root = session.document().root();
    std::fs::copy(root.join("samples/test.wav"), root.join("samples/loop.wav")).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(root).unwrap());
    let saved = ndms_storage::save_as(session.document(), &dir.path().join("Merged.nota")).unwrap();
    session.mark_saved_as(saved).unwrap();
    assert_eq!(clips(&session)[0]["sample"], clips(&session)[1]["sample"]);
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    let saved = ndms_storage::save_as(session.document(), &dir.path().join("Moved.nota")).unwrap();
    let rows = &saved.manifest()["tracks"][0]["audioClips"];
    assert!(rows[0].get("unknown").is_none());
    assert_eq!(rows[1]["unknown"], 42);
    assert_eq!(rows[1]["startBeat"], 5.);
    assert_eq!(rows[1]["loop"]["duration"], 0.75);
}

#[test]
fn repeated_sample_on_identically_named_tracks_uses_track_and_clip_ids_together() {
    let (dir, session) = repeated_sample();
    let root = session.document().root();
    let mut m = session.document().manifest().clone();
    m["tracks"][1] = m["tracks"][0].clone();
    m["tracks"][1]["audioClips"][0]["future"]["label"] = json!("other");
    std::fs::write(root.join("project.json"), m.to_string()).unwrap();
    let view = br#"{"trackHeights":[{"index":0,"height":47}]}"#;
    std::fs::write(root.join("track-view.json"), view).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(root).unwrap());
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    let target = dir.path().join("Identical.nota");
    let saved = ndms_storage::save_as(session.document(), &target).unwrap();
    for (i, label) in ["first", "other"].iter().enumerate() {
        let rows = &saved.manifest()["tracks"][i]["audioClips"];
        assert_eq!(rows[0]["future"]["label"], *label);
        assert_eq!(rows[0]["startBeat"], 4.);
        assert_eq!(rows[1]["future"]["label"], "second");
        assert_eq!(rows[1]["startBeat"], 8.);
    }
    assert_eq!(std::fs::read(target.join("track-view.json")).unwrap(), view);

    // Even a session with stable identities must keep the original opaque values.
    let mut changed = session.document().manifest().clone();
    changed["tracks"][0]["audioClips"][0]["future"]["label"] = json!("other");
    let changed = session.document().with_same_audio_order(changed).unwrap();
    let target = dir.path().join("Invalid.nota");
    assert!(matches!(ndms_storage::save_as(&changed, &target),
        Err(ndms_storage::SaveError::Metadata(path)) if path == "/tracks/0/audioClips/0/future"
    ));
    assert!(!target.exists());
}
