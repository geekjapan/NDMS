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
    let (preview, _) = init
        .prepare(None, Vec::<PreparedAudio>::new(), &[("volume", 0.4)])
        .unwrap();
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

#[test]
fn replace_one_mosaic_pad_in_a_drum_or_nested_drum_rack_and_preserve_siblings() {
    use ndms_racks::Payload;
    use ndms_session::{Command, DeviceKind, RackEdit};

    let sample = |period: usize| {
        let audio = Audio {
            sample_rate: 48_000,
            frames: (0..4_800)
                .map(|i| {
                    let t = (i % period) as f64 / period as f64;
                    [(std::f64::consts::TAU * t).sin() as f32 * 0.2; 2]
                })
                .collect(),
        };
        PreparedAudio::stage(Arc::new(audio), 1).unwrap()
    };
    let program = "mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    for nested in [false, true] {
        let mut drum = RackState::empty(RackKind::Drum);
        for trigger in [36, 37] {
            drum.chains.push(Chain {
                trigger,
                instrument: Child {
                    kind: 17,
                    ..Child::default()
                },
                ..Chain::default()
            });
        }
        let (kind, root) = if nested {
            let mut root = RackState::empty(RackKind::Instrument);
            root.chains.push(Chain::default());
            root.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                },
                ..Chain::default()
            });
            (3, root)
        } else {
            (4, drum)
        };
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&root.encode().unwrap())
            .unwrap();
        let doc = doc.with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1, "instrument":{"kind":kind,"state":state},"midiClips":[{
                "startBeat":0,"lengthBeats":1,"notes":[{"pitch":36,"start":0,"length":1,"velocity":0.8}]
            }]}]
        })).unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let load = |chain, sample| {
            let preset =
                PreparedFactoryMosaicPreset::from_import(program.into(), vec![sample], vec![])
                    .unwrap();
            let edit = RackEdit::LoadMosaicPreset { chain, preset };
            if nested {
                Command::EditNestedDrumRack {
                    rack,
                    outer_chain: 1,
                    edit,
                }
            } else {
                Command::EditRack { rack, edit }
            }
        };
        let first = sample(96);
        let other = sample(75);
        let replacement = sample(108);
        let before = session.stamp();
        let original = session.document().manifest().clone();
        assert!(
            session
                .apply(before, &[load(0, first.clone()), load(2, other.clone())])
                .is_err()
        );
        assert_eq!(session.stamp(), before);
        assert_eq!(session.document().manifest(), &original);
        session
            .apply(before, &[load(0, first.clone()), load(1, other.clone())])
            .unwrap();
        let render = |doc: &ProjectDocument| {
            Renderer::prepare(doc, 48_000)
                .unwrap()
                .render(2400, 120)
                .unwrap()
                .frames
        };
        let old = render(session.document());
        assert!(old.iter().flatten().any(|v| v.abs() > 0.001));
        assert!(session.document().prepared_audio(first.path()).is_some());
        assert!(
            session
                .apply(before, &[load(0, replacement.clone())])
                .is_err()
        );
        session
            .apply(session.stamp(), &[load(0, replacement.clone())])
            .unwrap();
        let updated = render(session.document());
        assert_ne!(updated, old);
        assert!(session.document().prepared_audio(first.path()).is_none());
        assert!(session.document().prepared_audio(other.path()).is_some());
        let check = |session: &ProjectSession| {
            let instrument = &session.document().manifest()["tracks"][0]["instrument"];
            let table = instrument["mosaicSamples"].as_array().unwrap();
            assert_eq!(table.len(), 2);
            for (row, asset) in table.iter().zip([&other, &replacement]) {
                let path = session
                    .document()
                    .resolve_sample(row["sample"].as_str().unwrap())
                    .unwrap();
                assert!(std::fs::read(path).unwrap() == std::fs::read(asset.path()).unwrap());
            }
            let root = ndms_racks::read_state(
                session.document(),
                if nested {
                    RackKind::Instrument
                } else {
                    RackKind::Drum
                },
                instrument["state"].as_str(),
            )
            .unwrap();
            let drum = if nested {
                root.chains[1].instrument.payload.rack().unwrap()
            } else {
                &root
            };
            for (index, slot) in [(0, 1), (1, 0)] {
                let state = drum.chains[index].instrument.payload.bytes().unwrap();
                let program = ndms_instruments::mosaic_program_text(Some(state)).unwrap();
                let expected = format!("file bundleSample:{slot}");
                assert!(program.lines().any(|line| line == expected));
            }
        };
        check(&session);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Pads.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        check(&reopened);
        assert_eq!(render(reopened.document()), updated);
        session.undo(session.stamp()).unwrap();
        assert_eq!(render(session.document()), old);
        assert!(session.document().prepared_audio(first.path()).is_some());
        session.redo(session.stamp()).unwrap();
        check(&session);
        assert_eq!(render(session.document()), updated);
    }
}

#[path = "../../mcp/tests/support/synthetic_sf2.rs"]
mod soundfont;

#[test]
fn relink_nota_soundfont_preserves_edits_extents_and_unrelated_files() {
    use ndms_instruments::{mosaic_program_text, with_mosaic_program};
    use ndms_session::Command;
    use std::fs::{self, File};

    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("Moved %=音.sf2");
    let mut sf2 = soundfont::synthetic_sf2();
    let header = sf2.windows(4).position(|w| w == b"shdr").unwrap() + 8;
    sf2[header + 20..header + 24].copy_from_slice(&2_u32.to_le_bytes());
    sf2[header + 24..header + 28].copy_from_slice(&4797_u32.to_le_bytes());
    fs::write(&path, sf2).unwrap();
    let previous = "mosaic 1\nname Edited\nsource sf2 C:\\Old\\Test%20Font.sf2 0:5\npidx 0\n\
                    report file=original.sf2 imp=2\nrign sample 1\n\
                    file C:\\Old\\Test%20Font.sf2 sf2=0 pre=2 post=3\n\
                    file C:\\Old\\Test%20Font.sf2 sf2=0 pre=2 post=3\n\
                    file C:\\Old\\Test%20Font.sf2 sf2=0\nfile data:Other.sf2 sf2=0\n\
                    group gain=-5 name=Edited%20layer\nzone f=0 root=62 s=15 e=4200 lm=1 ls=81 le=980\n\
                    zone f=1 root=64 trig=1\nzone f=2 root=72 klo=70\nzone f=3 root=80\n";
    let state = with_mosaic_program(None, previous).unwrap();
    let (doc, state) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let mut session = ProjectSession::new(doc.with_manifest(json!({
        "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":17,"state":state},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap());
    let track = session.track_id(0).unwrap();
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let text = |doc: &ProjectDocument| {
        let state = doc.manifest()["tracks"][0]["instrument"]["state"]
            .as_str()
            .unwrap();
        let bytes = doc
            .staged_plugin_bytes(state)
            .map(Vec::from)
            .unwrap_or_else(|| fs::read(doc.resolve_bundle_file(state).unwrap()).unwrap());
        mosaic_program_text(Some(&bytes)).unwrap().to_owned()
    };
    let empty = render(session.document());
    assert!(empty.iter().flatten().all(|&v| v == 0.));
    let before = session.stamp();
    let layout = Arc::new(session.mosaic_layout(track).unwrap());
    assert_eq!(layout.soundfont_name(), Some("Test Font.sf2"));
    let prepare = |cancel| {
        PreparedFactoryMosaicPreset::relink_soundfont(
            layout.clone(),
            &path,
            File::open(&path).unwrap(),
            || cancel,
        )
    };
    assert!(prepare(true).is_err());
    let preset = prepare(false).unwrap();
    assert_eq!(session.stamp(), before);
    drop(source);
    let command = Command::LoadFactoryMosaicPreset {
        track,
        chain: None,
        preset,
    };
    session
        .apply(before, std::slice::from_ref(&command))
        .unwrap();
    assert_eq!(session.mosaic_zone_layout(track).unwrap(), layout.zones);
    let pcm = render(session.document());
    assert!(pcm.iter().flatten().any(|v| v.abs() > 0.001));
    let edited = text(session.document());
    assert!(edited.contains(
        "Moved%20%25%3D音.sf2 0:5\npidx 0\nreport file=original.sf2 imp=2\nrign sample 1\n"
    ));
    assert_eq!(
        edited
            .matches("Moved%20%25%3D音.sf2 sf2=0 pre=2 post=3 copy=bundleSample:0")
            .count(),
        2
    );
    assert!(
        edited.contains(
            "Moved%20%25%3D音.sf2 sf2=0 copy=bundleSample:1\nfile data:Other.sf2 sf2=0\n"
        )
    );
    assert!(edited.ends_with(&previous[previous.find("group gain").unwrap()..]));
    assert!(session.apply(session.stamp(), &[command]).is_err());
    session.undo(session.stamp()).unwrap();
    assert_eq!(text(session.document()), previous);
    assert_eq!(render(session.document()), empty);
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), pcm);
    let output = tempfile::tempdir().unwrap();
    let bundle = output.path().join("Moved.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    drop(session);
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(text(&reopened), edited);
    let copies = reopened.manifest()["tracks"][0]["instrument"]["mosaicSamples"]
        .as_array()
        .unwrap();
    assert_eq!(copies.len(), 2);
    for (copy, frames) in copies.iter().zip([4800, 4795]) {
        let path = reopened
            .resolve_sample(copy["sample"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            ndms_media::WavReader::open(File::open(path).unwrap())
                .unwrap()
                .len(),
            frames
        );
    }
    assert_eq!(render(&reopened), pcm);
}

#[test]
fn missing_soundfont_copy_waits_for_relink_and_does_not_leave_dead_slots() {
    use ndms_instruments::with_mosaic_program;
    use ndms_session::Command;
    use std::fs::{self, File};

    let folder = tempfile::tempdir().unwrap();
    let old = folder.path().join("old.nota");
    fs::create_dir_all(old.join("plugin-states")).unwrap();
    fs::create_dir(old.join("samples")).unwrap();
    let font = old.join("live.sf2");
    fs::write(&font, soundfont::synthetic_sf2()).unwrap();
    let state = with_mosaic_program(None, "mosaic 1\nsource sf2 live.sf2 0:5\npidx 0\nfile live.sf2 sf2=0 copy=bundleSample:0\nzone f=0\n").unwrap();
    fs::write(old.join("plugin-states/map.bin"), state).unwrap();
    fs::write(old.join("project.json"),json!({
        "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":17,"state":"plugin-states/map.bin",
            "mosaicSamples":[{"sample":"samples/missing.wav"}]},
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}]}]
    }).to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&old).unwrap());
    let track = session.track_id(0).unwrap();
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    assert!(
        render(session.document())
            .iter()
            .flatten()
            .all(|&v| v == 0.)
    );
    for _ in 0..2 {
        let layout = Arc::new(session.mosaic_layout(track).unwrap());
        let preset = PreparedFactoryMosaicPreset::relink_soundfont(
            layout,
            &font,
            File::open(&font).unwrap(),
            || false,
        )
        .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::LoadFactoryMosaicPreset {
                    track,
                    chain: None,
                    preset,
                }],
            )
            .unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let played = render(session.document());
    assert!(played.iter().flatten().any(|s| s.abs() > 0.001));
    let recovered = folder.path().join("recovered.nota");
    ndms_storage::save_as(session.document(), &recovered).unwrap();
    assert_eq!(render(&ProjectDocument::open(&recovered).unwrap()), played);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(
        render(session.document())
            .iter()
            .flatten()
            .all(|&v| v == 0.)
    );
}

#[test]
fn nested_mosaic_relink_survives_sibling_removal_and_slot_renumbering() {
    use ndms_instruments::with_mosaic_program;
    use ndms_racks::Payload;
    use ndms_session::{Command, DeviceKind, MosaicEdit, RackEdit};
    use std::fs::{self, File};

    let mut drum = RackState::empty(RackKind::Drum);
    for (trigger, program) in [
        (36, "mosaic 1\nfile bundleSample:0\nzone f=0\n"),
        (
            37,
            "mosaic 1\nsource sf2 samples:Lost.sf2 0:5\nfile samples:Lost.sf2 sf2=0\nzone f=0 root=61\n",
        ),
    ] {
        drum.chains.push(Chain {
            trigger,
            instrument: Child {
                kind: 17,
                payload: Payload::Bytes(with_mosaic_program(None, program).unwrap()),
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let other = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48000,
            frames: vec![[0.25; 2]; 4800],
        }),
        1,
    )
    .unwrap();
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let doc = doc.with_prepared_audio_asset(other.clone()).unwrap().with_manifest(json!({
        "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":3,"state":state,
            "mosaicSamples":[{"sample":other.path()}]},
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":37,"start":0,"length":1,"velocity":0.8}]}]}]
    })).unwrap();
    let mut session = ProjectSession::new(doc);
    let rack = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let layout = session.rack_mosaic_layout_at(rack, Some(0), 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Moved.sf2");
    fs::write(&path, soundfont::synthetic_sf2()).unwrap();
    let preset = PreparedFactoryMosaicPreset::relink_soundfont(
        Arc::new(layout),
        &path,
        File::open(&path).unwrap(),
        || false,
    )
    .unwrap();
    let edit = |edit| Command::EditNestedDrumRack {
        rack,
        outer_chain: 0,
        edit,
    };
    session
        .apply(
            session.stamp(),
            &[edit(RackEdit::LoadMosaicPreset { chain: 1, preset })],
        )
        .unwrap();
    assert!(session.document().prepared_audio(other.path()).is_some());
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let pcm = render(session.document());
    assert!(pcm.iter().flatten().any(|s| s.abs() > 0.001));
    session
        .apply(
            session.stamp(),
            &[edit(RackEdit::EditMosaic {
                chain: 0,
                edit: MosaicEdit::ResetCard,
            })],
        )
        .unwrap();
    assert!(session.document().prepared_audio(other.path()).is_none());
    assert_eq!(render(session.document()), pcm);
    session.undo(session.stamp()).unwrap();
    assert!(session.document().prepared_audio(other.path()).is_some());
    session.redo(session.stamp()).unwrap();
    fs::remove_file(&path).unwrap();
    let bundle = dir.path().join("Rack.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][0]["instrument"]["mosaicSamples"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(render(&reopened), pcm);
}
