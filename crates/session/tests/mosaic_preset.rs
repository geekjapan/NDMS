// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{PreparedFactoryMosaicPreset, ProjectSession};
use serde_json::json;

#[test]
fn mosaic_preset_loads_rack_chain_and_survives_undo_and_reopen() {
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 17,
            ..Child::default()
        },
        ..Chain::default()
    });
    let document = ProjectDocument::new();
    let (document, state) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
    let document = document.with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"instrument":{"kind":3,"state":state},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let program = "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4800)
                .map(|i| [((i % 96) as f32 - 48.0) * 0.004; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let wrong = session
        .prepare_mosaic_preset(session.stamp(), Some(track), Some(1), "Wrong")
        .unwrap();
    assert!(wrong.is_none());
    let before = session.stamp();
    let worker = session
        .prepare_mosaic_preset(before, Some(track), Some(0), "Synthetic")
        .unwrap()
        .unwrap();
    let (preview, affected) = worker
        .prepare(Some(program), vec![sample], &[("volume", 0.75)])
        .unwrap();
    assert_eq!(affected, track);
    assert_eq!(session.stamp(), before);
    session.commit_preview(preview).unwrap();

    let render = |document: &ProjectDocument| {
        Renderer::prepare(document, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let played = render(session.document());
    assert!(played.iter().flatten().any(|sample| sample.abs() > 0.001));
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic Rack.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert!(
        reopened.manifest()["tracks"][0]["instrument"]["mosaicSamples"][0]["sample"]
            .as_str()
            .unwrap()
            .starts_with("samples/")
    );
    assert_eq!(render(&reopened), played);
    session.undo(session.stamp()).unwrap();
    assert!(
        render(session.document())
            .iter()
            .flatten()
            .all(|sample| *sample == 0.0)
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), played);

    let init = session
        .prepare_mosaic_preset(session.stamp(), Some(track), Some(0), "Init")
        .unwrap()
        .unwrap();
    let (preview, _) = init.prepare(None, vec![], &[("volume", 0.4)]).unwrap();
    session.commit_preview(preview).unwrap();
    let changed = render(session.document());
    assert!(changed.iter().flatten().any(|sample| sample.abs() > 0.001));
    assert_ne!(changed, played);
    session.undo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), played);
}

#[test]
fn oversized_rack_mosaic_is_rejected_before_building_the_editor_layout() {
    let size = 8 * 1024 * 1024 + 1;
    let mut program = ndms_instruments::with_mosaic_program(None, "").unwrap();
    program.truncate(program.len() - 4);
    program.extend((size as u32).to_le_bytes());
    let header = program.len();
    program.extend(b"mosaic 1\n");
    program.resize(header + size, b' ');
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 17,
            payload: ndms_racks::Payload::Bytes(program),
            ..Child::default()
        },
        ..Chain::default()
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let session = ProjectSession::new(
        document
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "instrument": {"kind": 3, "state": state}}]
            }))
            .unwrap(),
    );
    let rack = session
        .device_id(
            session.track_id(0).unwrap(),
            ndms_session::DeviceKind::Instrument,
            0,
        )
        .unwrap();
    assert!(matches!(
        session.rack_mosaic_zone_layout(rack, 0),
        Err(ndms_session::SessionError::InvalidEdit(
            "Mosaic program exceeds its size limit"
        ))
    ));
}

#[test]
fn detached_mosaic_import_rejects_invalid_programs_and_overrides() {
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 16],
        }),
        1,
    )
    .unwrap();
    for program in [
        "",
        "mosaic 1\nfile bundleSample:0\n",
        "mosaic 1\nfile private.wav\nzone f=0\n",
        "mosaic 1\nfile bundleSample:0\nzone f=1\n",
    ] {
        assert!(
            PreparedFactoryMosaicPreset::from_import(program.into(), vec![sample.clone()], vec![],)
                .is_err()
        );
    }
    let valid = "mosaic 1\nfile bundleSample:0\nzone f=0\n";
    for overrides in [
        vec![("private_name", 0.5)],
        vec![("volume", f32::NAN)],
        vec![("volume", 0.5), ("volume", 0.25)],
    ] {
        assert!(PreparedFactoryMosaicPreset::from_import(
            valid.into(), vec![sample.clone()], overrides,
        ).is_err());
    }
}
