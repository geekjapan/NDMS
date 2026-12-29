// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{SamplerProgram, sampler_controls, sampler_editor_program};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, SampleInstrumentKind};
use serde_json::json;

fn legacy(flags: u32, cuts: &[i64]) -> Vec<u8> {
    let mut bytes = b"SLC1".to_vec();
    bytes.extend(flags.to_le_bytes());
    bytes.extend(60u32.to_le_bytes());
    bytes.extend((cuts.len() as u32).to_le_bytes());
    bytes.extend(120f64.to_le_bytes());
    bytes.extend(cuts.iter().flat_map(|v| v.to_le_bytes()));
    bytes
}

#[test]
fn invalid_saved_program_keeps_json_controls_but_incoming_state_stays_strict() {
    let settings = json!({"sample":"samples/test.wav","params":[0.375, 0.25],"loop":true});
    let expected = sampler_controls(&settings, None).unwrap();
    let mut params = legacy(1, &[-1]);
    params.extend(0.1f32.to_le_bytes());
    params.extend(f32::NAN.to_le_bytes());
    let mut bad_note = legacy(1, &[]);
    bad_note[8] = 128;
    let mut bad_bpm = legacy(1, &[]);
    bad_bpm[16..24].copy_from_slice(&401f64.to_le_bytes());
    let mut truncated = legacy(1, &[]);
    truncated[12] = 1;
    for bytes in [
        b"S".to_vec(),
        b"SLC1".to_vec(),
        b"SLC2".to_vec(),
        b"unknown".to_vec(),
        legacy(12, &[]),
        legacy(1, &[0]),
        legacy(1, &[i64::MIN]),
        legacy(1, &[4, -4]),
        legacy(1, &[5, -3]),
        legacy(1, &[1; 64]),
        bad_note,
        bad_bpm,
        truncated,
        params,
    ] {
        assert_eq!(
            sampler_editor_program(&settings, Some(&bytes)).unwrap(),
            SamplerProgram::default()
        );
        assert_eq!(sampler_controls(&settings, Some(&bytes)).unwrap(), expected);
        assert!(
            ndms_instruments::restored_sampler_state(
                &ProjectDocument::new(),
                &json!({"kind":1}),
                &bytes,
            )
            .is_err()
        );
    }
    let good = legacy(11, &[-3, 7]);
    let program = sampler_editor_program(&settings, Some(&good)).unwrap();
    assert_eq!(program.cuts(), &[-3, 7]);
    assert_eq!(program.first_note, 60);
    assert_eq!(program.playback, ndms_instruments::SamplerPlayback::Sync);
    assert_eq!(sampler_controls(&settings, Some(&good)).unwrap(), expected);
    let mut v2 = ndms_instruments::sampler_program_state(&settings, None, &program).unwrap();
    v2[7] = 128;
    v2[44] = 5;
    assert_eq!(
        sampler_editor_program(&settings, Some(&v2)).unwrap(),
        program
    );
}

#[test]
fn damaged_slice_blob_survives_save_and_undo_until_explicitly_edited() {
    let bytes = b"SLC1";
    let (doc, reference) = ProjectDocument::new().with_plugin_state(bytes).unwrap();
    let mut raw = doc.manifest().clone();
    raw["tracks"] = json!([{"type":1, "instrument":{"kind":1, "state":reference,
        "sampler":{"params":[0.25, 0.75],"other":"kept"}}}]);
    let mut session = ProjectSession::new(doc.with_manifest(raw).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let read = |doc: &ProjectDocument| {
        let instrument = &doc.manifest()["tracks"][0]["instrument"];
        assert_eq!(instrument["sampler"]["other"], "kept");
        std::fs::read(
            doc.resolve_bundle_file(instrument["state"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap()
    };
    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("copy.nota");
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let (program, values) = session.sampler_editor_program(track).unwrap();
    assert_eq!(program, SamplerProgram::default());
    assert_eq!(&values[..2], &[0.25, 0.75]);
    session
        .apply(
            session.stamp(),
            &[Command::SetSampleRoot {
                track,
                kind: SampleInstrumentKind::Sampler,
                root: 57,
            }],
        )
        .unwrap();
    ndms_storage::save_as(session.document(), &copy).unwrap();
    assert_eq!(read(&ProjectDocument::open(&copy).unwrap()), bytes);
    let stamp = session.stamp();
    assert!(
        session
            .set_instrument_state(stamp, track, &legacy(12, &[]))
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    let mut invalid = program.clone();
    invalid.set_cuts(vec![8, 4]);
    assert!(
        session
            .apply(
                stamp,
                &[Command::SetSamplerProgram {
                    device,
                    program: invalid
                }]
            )
            .is_err()
    );
    let mut edited = program;
    edited.sliced = true;
    edited.set_cuts(vec![2, -6]);
    session
        .apply(
            stamp,
            &[Command::SetSamplerProgram {
                device,
                program: edited.clone(),
            }],
        )
        .unwrap();
    assert_eq!(
        session.sampler_editor_program(track).unwrap(),
        (edited.clone(), values.clone())
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(read(session.document()), bytes);
    session.redo(session.stamp()).unwrap();
    let repaired = folder.path().join("repaired.nota");
    ndms_storage::save_as(session.document(), &repaired).unwrap();
    let saved = ProjectSession::new(ProjectDocument::open(&repaired).unwrap());
    assert_eq!(
        saved
            .sampler_editor_program(saved.track_id(0).unwrap())
            .unwrap(),
        (edited, values)
    );
    session.undo(session.stamp()).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 1,
                value: 0.125,
            }],
        )
        .unwrap();
    assert_eq!(
        &session.sampler_editor_program(track).unwrap().1[..2],
        &[0.25, 0.125]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(read(session.document()), bytes);
    assert_eq!(
        session
            .command_snapshot()
            .sampler_replacement_loop(track)
            .unwrap(),
        (false, true)
    );
}
