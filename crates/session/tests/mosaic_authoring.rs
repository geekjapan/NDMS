// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_engine::Renderer;
use ndms_instruments::read_parameter_values;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::ProjectSession;
use serde_json::json;

#[test]
fn mosaic_program_install_requires_prepared_files_and_survives_reopen() {
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4800)
                .map(|i| [((i % 96) as f32 - 48.0) * 0.005; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"instrument":{"kind":17},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let settings = &[("volume", 0.75)];
    let program = "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    for rejected in [
        program.replace("bundleSample:0", "/tmp/ambient.wav"),
        program.replace("bundleSample:0", "bundleSample:1"),
        program.replace("file bundleSample:0", "file bundleSample:0 sf2=3"),
    ] {
        assert!(
            session
                .preview_mosaic_program(
                    session.stamp(),
                    Some(track),
                    "Synthetic",
                    &rejected,
                    vec![sample.clone()],
                    settings,
                )
                .is_err()
        );
    }
    let (preview, affected) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Synthetic",
            program,
            vec![sample],
            settings,
        )
        .unwrap();
    assert_eq!(affected, track);
    assert!(session.document().manifest()["tracks"][0]["instrument"]["state"].is_null());
    session.commit_preview(preview).unwrap();
    let render = |document: &ProjectDocument| {
        Renderer::prepare(document, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let pcm = render(session.document());
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let instrument = &reopened.manifest()["tracks"][0]["instrument"];
    let reference = instrument["mosaicSamples"][0]["sample"].as_str().unwrap();
    assert!(reference.starts_with("samples/") && reference.ends_with(".wav"));
    assert_eq!(
        read_parameter_values(&reopened, instrument).unwrap()[0],
        0.75
    );
    assert_eq!(render(&reopened), pcm);
    session.mark_saved_as(reopened).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(render(session.document()), pcm);
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"].is_null());
    session.redo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(render(session.document()), pcm);
}

#[test]
fn mosaic_batch_keeps_only_referenced_candidate_states_and_preserves_undo() {
    use std::collections::BTreeSet;

    use ndms_instruments::{mosaic_program_text, with_mosaic_program};
    use ndms_session::{Command, DeviceKind, MosaicEdit, MosaicGroupEdit};

    // Exercise both retained bytes and the existing large-state disk fallback.
    for name_size in [20, 64 * 1024] {
        let program = format!(
            "mosaic 1\nname {}\ngroup name=Original\n",
            "a".repeat(name_size)
        );
        let original = with_mosaic_program(None, &program).unwrap();
        let with_gain = |gain: i32| {
            with_mosaic_program(
                None,
                &program.replace(
                    "group name=Original",
                    &format!("group name=Original gain={gain}"),
                ),
            )
            .unwrap()
        };
        let reference_for =
            |bytes: &[u8]| ProjectDocument::new().with_plugin_state(bytes).unwrap().1;
        let nested_value = reference_for(&with_gain(-6));
        let nested_key = reference_for(&with_gain(-5));

        let (document, original_ref) = ProjectDocument::new().with_plugin_state(&original).unwrap();
        let (document, preexisting) = document
            .with_plugin_state(b"pre-existing staged bytes")
            .unwrap();
        let original_path = document.resolve_bundle_file(&original_ref).unwrap();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"type":1,"instrument":{"kind":17,"state":original_ref}},
            {"type":1,"instrument":{"kind":17,"state":original_ref}}
        ]);
        manifest["unknownExtension"] =
            json!([{"state":nested_value}, {(nested_key.clone()): true}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let before = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let group_gain = |gain_db| Command::EditMosaic {
            track,
            edit: MosaicEdit::Group {
                index: Some(0),
                changes: MosaicGroupEdit {
                    gain_db: Some(gain_db),
                    ..MosaicGroupEdit::default()
                },
            },
        };
        let edit_volume = |value| Command::SetBuiltinDeviceParameters {
            track,
            chain: DeviceKind::Instrument,
            device_index: 0,
            values: vec![(0, value)],
        };
        let bad = Command::EditMosaic {
            track,
            edit: MosaicEdit::Zone {
                index: 0,
                changes: None,
            },
        };
        assert!(
            session
                .preview(stamp, &[group_gain(-1.), edit_volume(0.25), bad])
                .is_err()
        );
        assert_eq!(
            std::fs::read_dir(original_path.parent().unwrap())
                .unwrap()
                .count(),
            2
        );

        let mut commands = vec![group_gain(-6.), group_gain(-5.)];
        for step in 1..=20 {
            commands.push(group_gain(f64::from(step)));
            commands.push(edit_volume(f64::from(step) / 32.));
        }
        let next = session.apply(stamp, &commands).unwrap();
        let document = session.document();
        let files_after_commit = if name_size == 20 { 2 } else { 5 };
        assert_eq!(
            std::fs::read_dir(original_path.parent().unwrap())
                .unwrap()
                .count(),
            files_after_commit
        );
        let current_ref = document.manifest()["tracks"][0]["instrument"]["state"]
            .as_str()
            .unwrap();
        assert_eq!(
            document.manifest()["tracks"][1]["instrument"]["state"],
            original_ref
        );
        assert_eq!(
            document.manifest()["unknownExtension"],
            before["unknownExtension"]
        );
        let current = std::fs::read(document.resolve_bundle_file(current_ref).unwrap()).unwrap();
        assert!(
            mosaic_program_text(Some(&current))
                .unwrap()
                .contains("group name=Original gain=20")
        );
        assert_eq!(
            read_parameter_values(document, &document.manifest()["tracks"][0]["instrument"])
                .unwrap()[0],
            0.625
        );
        let staged = document
            .staged_plugin_states()
            .map(|entry| entry.unwrap().0)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            staged,
            [
                original_ref.as_str(),
                preexisting.as_str(),
                nested_value.as_str(),
                nested_key.as_str(),
                current_ref
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(
            std::fs::read_dir(original_path.parent().unwrap())
                .unwrap()
                .count(),
            staged.len()
        );

        session.undo(next).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(std::fs::read(&original_path).unwrap(), original);
        let redo = session.redo(session.stamp()).unwrap();
        assert_eq!(session.stamp(), redo);
        assert_eq!(
            session.document().manifest()["unknownExtension"],
            before["unknownExtension"]
        );
    }
}
