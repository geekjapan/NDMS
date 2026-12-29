// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

fn audition(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut frames = vec![[0.; 2]; 8192];
    assert!(Renderer::render_audition(doc, 48_000, &mut frames, || false).unwrap());
    frames
}

#[test]
fn editing_a_legacy_inline_control_updates_the_audible_value_and_keeps_the_sample() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":1,
                "instrument":{"kind":10, "sampler":{"params":[0.2,0.8,0.1], "rootNote":56}},
                "midiClips":[{"startBeat":0,"lengthBeats":1,
                "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}]}]
            }))
            .unwrap(),
    );
    let original = session.document().clone();
    let before = audition(&original);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 0,
                value: 0.55,
            }],
        )
        .unwrap();
    let after = audition(session.document());
    assert!(
        before
            .iter()
            .zip(&after)
            .any(|(a, b)| (a[0] - b[0]).abs() > 0.001)
    );
    let edited = session.document().clone();
    let node = &edited.manifest()["tracks"][0]["instrument"];
    assert_eq!(node["sampler"]["rootNote"], 56);
    assert_eq!(
        ndms_instruments::read_parameter_values(&edited, node).unwrap()[..3],
        [0.55, 0.8, 0.1]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), original.manifest());
    assert_eq!(audition(session.document()), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(audition(session.document()), after);
}

#[test]
fn all_named_lanes_record_from_the_audible_patch_and_reopen_with_the_embedded_sample() {
    use ndms_session::{
        AutomationBreakpoint, AutomationLaneKey, SampleInstrumentKind, preset::GrainSample,
    };
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":10},
                "midiClips":[{"startBeat":0,"lengthBeats":1,
                "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}]}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let asset = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 32000,
            frames: (0..16384)
                .map(|i| [(i % 67 - 33) as f32 / 128.; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::load_instrument_sample(
                track,
                SampleInstrumentKind::Grain,
                asset,
                55,
                "Sample 2".into(),
            )],
        )
        .unwrap();
    let mut manifest = session.document().manifest().clone();
    let sampler = &mut manifest["tracks"][0]["instrument"]["sampler"];
    sampler["params"] = json!([0.125, 0.675, 0.0]);
    sampler["extension"] = json!({"version":2});
    let original = session.document().with_manifest(manifest).unwrap();
    let before = audition(&original);
    let mut session = ProjectSession::new(original.clone());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let sample = |s: &ProjectSession| {
        GrainSample::capture(s, s.track_id(0).unwrap())
            .unwrap()
            .unwrap()
            .0
    };
    let embedded = sample(&session);
    let mut values = ndms_instruments::parameter_values(10, None).unwrap();
    values[..3].copy_from_slice(&[0.125, 0.675, 0.0]);
    let point = |beat, value| AutomationBreakpoint {
        beat,
        value,
        curve: 0.,
    };
    let writes: Vec<_> = (0..23)
        .map(|index| {
            let value = if index == 19 { 0. } else { 0.25 };
            (
                Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                },
                vec![point(0.0625, 0.56), point(0.125, value)],
            )
        })
        .collect();
    let (preview, _) = session
        .command_snapshot()
        .prepare_recorded_parameters(&writes)
        .unwrap();
    assert_eq!(session.document().manifest(), original.manifest());
    session
        .apply_recorded_parameters(session.stamp(), &writes)
        .unwrap();
    let recorded = session.document().clone();
    let owner = &recorded.manifest()["tracks"][0];
    let lanes = owner["automation"].as_array().unwrap();
    assert_eq!(lanes.len(), 23);
    let ids = "position scan spray grainsize density coarse fine spread posrand pitchrand panrand scanmode filtype filfreq filreso attack decay sustain release volume pan grainshape drywet";
    for (index, id) in ids.split_whitespace().enumerate() {
        let lane = lanes
            .iter()
            .find(|lane| lane["pluginParamId"] == id)
            .unwrap();
        assert_eq!(
            AutomationLaneKey::named_instrument(owner, lane),
            Some(AutomationLaneKey(2, -1, index as i64))
        );
        assert_eq!(
            lane["points"][0]["value"].as_f64().unwrap() as f32,
            values[index],
            "{id}"
        );
    }
    let pcm = audition(&recorded);
    assert!(pcm == audition(preview.document()));
    assert!(pcm[..1500] == before[..1500]);
    assert!(before[3200..].iter().flatten().any(|v| v.abs() > 1e-4));
    assert!(pcm[3200..].iter().all(|&v| v == [0.; 2]));
    assert!(sample(&session) == embedded);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), original.manifest());
    assert!(audition(session.document()) == before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), recorded.manifest());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recorded.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let row = &reopened.document().manifest()["tracks"][0];
    assert_eq!(row["automation"], owner["automation"]);
    assert_eq!(
        row["instrument"]["sampler"]["ndmsPreparedSample"]["name"],
        "Sample 2"
    );
    assert_eq!(row["instrument"]["sampler"]["extension"]["version"], 2);
    assert!(sample(&reopened) == embedded);
    assert!(audition(reopened.document()) == pcm);
}

#[test]
fn v1_and_v2_racks_keep_their_legacy_patch_and_sample_after_lane_playback_and_save() {
    use ndms_project::PreparedAudio;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let audio = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 32_000,
            frames: (0..8192).map(|i| [(i % 23 - 11) as f32 / 48.; 2]).collect(),
        }),
        1,
    )
    .unwrap();
    for (version, kind) in [(1_u32, 3), (2, 4)] {
        let mut state = b"NRK1".to_vec();
        state.extend(version.to_le_bytes());
        state.extend([0; 36]);
        state.extend(1_u32.to_le_bytes());
        state.extend(1_f32.to_le_bytes());
        state.extend([0; 6]);
        if version == 2 {
            state.extend(60_i32.to_le_bytes());
        }
        state.extend(10_i32.to_le_bytes());
        let legacy = include_bytes!("../../instruments/tests/grain/legacy-params.bin");
        state.extend((legacy.len() as u32).to_le_bytes());
        state.extend(legacy);
        state.extend(0_u32.to_le_bytes());
        let (doc, reference) = ProjectDocument::new().with_plugin_state(&state).unwrap();
        let doc=doc.with_prepared_audio_asset(audio.clone()).unwrap().with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},"tracks":[{"type":1,
            "instrument":{"kind":kind,"state":reference,"rackGrainSamples":[{
                "chain":0,"deviceIndex":-1,"rootNote":60,"sample":audio.path(),"label":"Test pulse"}]},
            "automation":[{"target":3,"deviceIndex":-1,"chain":0,"slot":-1,"pluginParamId":"volume",
                "points":[{"beat":0,"value":0.8},{"beat":0.125,"value":0.8},{"beat":0.125,"value":0.}]}],
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}]}]
        })).unwrap();
        let expected = audition(&doc);
        assert!(expected[..3000].iter().flatten().any(|s| s.abs() > 0.001));
        assert!(expected[3100..].iter().all(|&x| x == [0.; 2]));
        let path = dir.path().join(format!("legacy-{version}.nota"));
        ndms_storage::save_as(&doc, &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let node = &reopened.manifest()["tracks"][0]["instrument"];
        assert_eq!(node["rackGrainSamples"][0]["label"], "Test pulse");
        let binary = reopened
            .resolve_bundle_file(node["state"].as_str().unwrap())
            .unwrap();
        assert_eq!(std::fs::read(binary).unwrap(), state);
        assert!(expected == audition(&reopened));
    }
}
