// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState, grouping::DRUM_BASE};
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit, preset::GrainSource};
use serde_json::json;

fn grain_rack(nested: bool) -> ProjectDocument {
    let mut drum = RackState::empty(RackKind::Drum);
    for trigger in [36, 37] {
        drum.chains.push(Chain {
            trigger,
            instrument: Child {
                kind: 10,
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let (kind, rack) = if nested {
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
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    doc.with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1, "instrument":{"kind":kind,"state":state},"midiClips":[{
            "startBeat":0,"lengthBeats":2,"active":true,
            "notes":[{"pitch":36,"start":0,"length":1,"velocity":0.8}]
        }]}]
    }))
    .unwrap()
}

fn play(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(doc, 48_000)
        .unwrap()
        .render(16_384, 128)
        .unwrap()
        .frames
}

#[test]
fn grain_uses_the_addressed_asset_after_the_original_source_is_gone() {
    for nested in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Grain.nota");
        let base = grain_rack(nested);
        let dry = play(&base);
        let expected = {
            let (asset, root) = GrainSource::Bits.prepare().unwrap();
            let mut manifest = base.manifest().clone();
            let host = if nested { DRUM_BASE - 1 } else { -1 };
            let table = &mut manifest["tracks"][0]["instrument"]["rackGrainSamples"];
            *table = json!([{"deviceIndex":host,"chain":1,"rootNote":root,"sample":asset.path()}]);
            let doc = base.with_prepared_audio_asset(asset).unwrap();
            assert_eq!(play(&doc.with_manifest(manifest.clone()).unwrap()), dry);
            manifest["tracks"][0]["instrument"]["rackGrainSamples"][0]["chain"] = json!(0);
            let selected = doc.with_manifest(manifest).unwrap();
            let rendered = play(&selected);
            assert!(rendered.iter().flatten().any(|x| x.abs() > 1e-4));
            assert!(rendered != dry, "Grain ignored the selected sample");
            ndms_storage::save_as(&selected, &path).unwrap();
            rendered
        };
        let reopened = ProjectDocument::open(&path).unwrap();
        let saved = &reopened.manifest()["tracks"][0]["instrument"]["rackGrainSamples"][0];
        assert!(saved["sample"].as_str().unwrap().starts_with("samples/"));
        assert_eq!(play(&reopened), expected);
    }
}

fn command(session: &ProjectSession, outer: Option<usize>, edit: RackEdit) -> Command {
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    match outer {
        Some(outer_chain) => Command::EditNestedDrumRack {
            rack,
            outer_chain,
            edit,
        },
        None => Command::EditRack { rack, edit },
    }
}

fn load(chain: usize, source: GrainSource) -> RackEdit {
    RackEdit::LoadGrainSource { chain, source }
}

fn table(session: &ProjectSession) -> &serde_json::Value {
    &session.document().manifest()["tracks"][0]["instrument"]["rackGrainSamples"]
}

#[test]
fn rack_grain_adopts_the_first_saved_copy_and_subsequent_pad_edits() {
    for outer in [None, Some(1)] {
        let temp = tempfile::tempdir().unwrap();
        let mut session = ProjectSession::new(grain_rack(outer.is_some()));
        for (index, edit) in [
            load(0, GrainSource::Bits),
            load(0, GrainSource::Sub),
            RackEdit::MoveChain { chain: 0, index: 1 },
            RackEdit::RemoveChain { chain: 1 },
        ]
        .into_iter()
        .enumerate()
        {
            apply(&mut session, outer, edit);
            let expected = play(session.document());
            let path = temp.path().join(format!("take-{index}.nota"));
            let saved = ndms_storage::save_as(session.document(), &path).unwrap();
            session.mark_saved_as(saved).unwrap();
            assert_eq!(session.document().root(), path);
            assert_eq!(play(session.document()), expected);
            let reopened = ProjectDocument::open(&path).unwrap();
            assert_eq!(play(&reopened), expected);
            session = ProjectSession::new(reopened);
        }
    }
}

#[test]
fn grouping_and_ungrouping_a_drum_rack_keeps_every_grain_pad() {
    let mut session = ProjectSession::new(grain_rack(false));
    apply(&mut session, None, load(0, GrainSource::Bits));
    apply(&mut session, None, load(1, GrainSource::Sub));
    let expected = play(session.document());
    let original = table(&session).clone();
    let track = session.track_id(0).unwrap();
    session
        .group_devices(session.stamp(), Some(track), (-1, 0), true, (-1, 0))
        .unwrap();
    let grouped = vec![(DRUM_BASE, 0), (DRUM_BASE, 1)];
    assert_eq!(addresses(&session), grouped);
    assert_eq!(play(session.document()), expected);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("grouped.nota");
    let saved = ndms_storage::save_as(session.document(), &path).unwrap();
    session.mark_saved_as(saved).unwrap();
    assert_eq!(play(&ProjectDocument::open(&path).unwrap()), expected);
    session
        .ungroup_rack(
            session.stamp(),
            Some(track),
            ndms_racks::grouping::Family::Instrument,
            0,
        )
        .unwrap();
    assert_eq!(addresses(&session), vec![(-1, 0), (-1, 1)]);
    for index in [0, 1] {
        assert_eq!(
            table(&session)[index]["ndmsGrainSource"],
            original[index]["ndmsGrainSource"]
        );
    }
    assert_eq!(play(session.document()), expected);
    session.undo(session.stamp()).unwrap();
    assert_eq!(addresses(&session), grouped);
    session.redo(session.stamp()).unwrap();
    assert_eq!(play(session.document()), expected);
}

#[test]
fn missing_nested_grain_sample_can_be_relinked_and_saved_again() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(grain_rack(true));
    apply(&mut session, Some(1), load(0, GrainSource::Bits));
    let expected = play(session.document());
    let path = temp.path().join("before.nota");
    let saved = ndms_storage::save_as(session.document(), &path).unwrap();
    session.mark_saved_as(saved).unwrap();
    let source = path.join(table(&session)[0]["sample"].as_str().unwrap());
    let moved = temp.path().join("moved.wav");
    std::fs::rename(source, &moved).unwrap();
    let mut reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let (preview, count) =
        reopened.prepare_sample_relink()(std::fs::File::open(moved).unwrap()).unwrap();
    assert_eq!(count, 1);
    reopened.commit_preview(preview).unwrap();
    assert_eq!(play(reopened.document()), expected);
    let copy = temp.path().join("restored.nota");
    let restored = ndms_storage::save_as(reopened.document(), &copy).unwrap();
    reopened.mark_saved_as(restored).unwrap();
    assert_eq!(play(&ProjectDocument::open(&copy).unwrap()), expected);
}

#[test]
fn a_recorded_take_can_be_committed_with_an_unsaved_grain_pad() {
    use ndms_media::Audio;
    use ndms_project::PreparedAudio;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(grain_rack(false));
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: ndms_session::TrackKind::Audio,
                name: "Take".into(),
            }],
        )
        .unwrap();
    apply(&mut session, None, load(0, GrainSource::Bits));
    let before = play(session.document());
    let take = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.125; 2]; 4800],
        }),
        1,
    )
    .unwrap();
    let (recorded, _) = session
        .document()
        .with_prepared_audio_clip(1, take, 0.0)
        .unwrap();
    let mut manifest = recorded.manifest().clone();
    manifest["tracks"][1]["audioClips"][0]["lengthFrames"] = json!(4800);
    let recorded = recorded.with_manifest(manifest).unwrap();
    let bundle = ndms_storage::save_as(&recorded, &temp.path().join("take.nota")).unwrap();
    session
        .commit_recorded_bundle(session.stamp(), bundle)
        .unwrap();
    let mixed = play(session.document());
    assert_ne!(mixed, before);
    session.undo(session.stamp()).unwrap();
    assert_eq!(play(session.document()), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(play(session.document()), mixed);
}

#[test]
fn rack_grain_load_is_atomic_reversible_and_bound_to_the_pad() {
    for outer in [None, Some(1)] {
        let mut session = ProjectSession::new(grain_rack(outer.is_some()));
        let original = session.document().manifest().clone();
        let dry = play(session.document());
        let edit = command(&session, outer, load(0, GrainSource::Bits));
        let bad = command(&session, outer, load(2, GrainSource::Bits));
        let before = session.stamp();
        assert!(session.apply(before, &[edit.clone(), bad]).is_err());
        assert_eq!(session.stamp(), before);
        assert_eq!(session.document().manifest(), &original);
        session.apply(before, &[edit]).unwrap();
        let wet = play(session.document());
        assert!(wet != dry);
        let row = &table(&session)[0];
        assert_eq!(row["chain"], 0);
        assert_eq!(row["deviceIndex"], outer.map_or(-1, |_| DRUM_BASE - 1));
        assert_eq!(GrainSource::from_sampler(row), Some(GrainSource::Bits));
        let path = row["sample"].as_str().unwrap().to_owned();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(play(session.document()) == dry);
        session.redo(session.stamp()).unwrap();
        assert!(play(session.document()) == wet);
        let replace = command(&session, outer, load(0, GrainSource::Sub));
        session.apply(session.stamp(), &[replace]).unwrap();
        assert_eq!(table(&session).as_array().unwrap().len(), 1);
        assert_eq!(
            GrainSource::from_sampler(&table(&session)[0]),
            Some(GrainSource::Sub)
        );
        assert!(
            session
                .document()
                .prepared_audio(std::path::Path::new(&path))
                .is_none()
        );
        session.undo(session.stamp()).unwrap();
        assert!(play(session.document()) == wet);
    }
}

fn apply(session: &mut ProjectSession, outer: Option<usize>, edit: RackEdit) {
    let request = command(session, outer, edit);
    session.apply(session.stamp(), &[request]).unwrap();
}

fn addresses(session: &ProjectSession) -> Vec<(i32, usize)> {
    let mut result: Vec<_> = table(session)
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            (
                row["deviceIndex"].as_i64().unwrap() as i32,
                row["chain"].as_u64().unwrap() as usize,
            )
        })
        .collect();
    result.sort_unstable();
    result
}

#[test]
fn grain_sources_follow_duplicate_move_replacement_and_removal_at_each_depth() {
    for outer in [None, Some(1)] {
        let mut session = ProjectSession::new(grain_rack(outer.is_some()));
        let host = outer.map_or(-1, |_| DRUM_BASE - 1);
        apply(&mut session, outer, load(0, GrainSource::Bits));
        let path = table(&session)[0]["sample"].as_str().unwrap().to_owned();
        let path = std::path::Path::new(&path);
        apply(
            &mut session,
            outer,
            RackEdit::DuplicateChain { chain: 0, index: 2 },
        );
        assert_eq!(addresses(&session), [(host, 0), (host, 2)]);
        apply(
            &mut session,
            outer,
            RackEdit::MoveChain { chain: 0, index: 1 },
        );
        assert_eq!(addresses(&session), [(host, 1), (host, 2)]);
        apply(
            &mut session,
            outer,
            RackEdit::SetChainInstrument {
                chain: 2,
                instrument_kind: 6,
            },
        );
        assert_eq!(addresses(&session), [(host, 1)]);
        assert!(session.document().prepared_audio(path).is_some());
        apply(&mut session, outer, RackEdit::RemoveChain { chain: 1 });
        assert!(table(&session).is_null());
        assert!(session.document().prepared_audio(path).is_none());
        session.undo(session.stamp()).unwrap();
        assert!(session.document().prepared_audio(path).is_some());
        assert_eq!(addresses(&session), [(host, 1)]);
    }
}

#[test]
fn duplicating_a_parent_rebases_all_nested_samples_without_touching_siblings() {
    let mut session = ProjectSession::new(grain_rack(true));
    apply(&mut session, Some(1), load(0, GrainSource::Bits));
    apply(&mut session, Some(1), load(1, GrainSource::Sub));
    apply(
        &mut session,
        None,
        RackEdit::SetChainInstrument {
            chain: 0,
            instrument_kind: 10,
        },
    );
    apply(&mut session, None, load(0, GrainSource::Bits));
    apply(
        &mut session,
        None,
        RackEdit::DuplicateChain { chain: 1, index: 0 },
    );
    assert_eq!(
        addresses(&session),
        [
            (DRUM_BASE - 2, 0),
            (DRUM_BASE - 2, 1),
            (DRUM_BASE, 0),
            (DRUM_BASE, 1),
            (-1, 1)
        ]
    );
    apply(&mut session, None, RackEdit::RemoveChain { chain: 0 });
    assert_eq!(
        addresses(&session),
        [(DRUM_BASE - 1, 0), (DRUM_BASE - 1, 1), (-1, 0)]
    );
    apply(
        &mut session,
        None,
        RackEdit::MoveChain { chain: 1, index: 0 },
    );
    assert_eq!(
        addresses(&session),
        [(DRUM_BASE, 0), (DRUM_BASE, 1), (-1, 1)]
    );
    apply(
        &mut session,
        None,
        RackEdit::SetChainInstrument {
            chain: 0,
            instrument_kind: 6,
        },
    );
    assert_eq!(addresses(&session), [(-1, 1)]);
}

#[test]
fn portable_rack_presets_restore_and_clear_grain_audio_even_when_state_bytes_match() {
    use ndms_session::preset::{PresetTarget, capture_rack};
    for outer in [None, Some(1)] {
        let mut session = ProjectSession::new(grain_rack(outer.is_some()));
        let track = session.track_id(0).unwrap();
        let kind = DeviceKind::Instrument;
        let empty = capture_rack(&session, track, kind, 0).unwrap();
        let dry = play(session.document());
        apply(&mut session, outer, load(0, GrainSource::Bits));
        let expected = play(session.document());
        let loaded = capture_rack(&session, track, kind, 0).unwrap();
        assert_eq!(empty.state, loaded.state);
        let install = |preset| Command::ApplyRackPreset {
            target: PresetTarget::InPlace { track, index: 0 },
            kind,
            builtin_kind: if outer.is_none() { 4 } else { 3 },
            preset: std::sync::Arc::new(preset),
        };
        session.apply(session.stamp(), &[install(empty)]).unwrap();
        assert!(table(&session).is_null());
        assert!(play(session.document()) == dry);
        session.undo(session.stamp()).unwrap();
        assert!(play(session.document()) == expected);
        drop(session);
        let mut dest = ProjectSession::new(grain_rack(outer.is_some()));
        let request = Command::ApplyRackPreset {
            target: PresetTarget::InPlace {
                track: dest.track_id(0).unwrap(),
                index: 0,
            },
            kind,
            builtin_kind: if outer.is_none() { 4 } else { 3 },
            preset: std::sync::Arc::new(loaded),
        };
        dest.apply(dest.stamp(), &[request]).unwrap();
        assert_eq!(
            GrainSource::from_sampler(&table(&dest)[0]),
            Some(GrainSource::Bits)
        );
        assert!(play(dest.document()) == expected);
        dest.undo(dest.stamp()).unwrap();
        assert!(play(dest.document()) == dry);
        dest.redo(dest.stamp()).unwrap();
        assert!(play(dest.document()) == expected);
    }
}

#[test]
fn malformed_rack_preset_bindings_never_change_the_destination() {
    use ndms_session::preset::{PresetTarget, capture_rack};
    let mut source = ProjectSession::new(grain_rack(true));
    apply(&mut source, Some(1), load(0, GrainSource::Bits));
    let kind = DeviceKind::Instrument;
    let valid = capture_rack(&source, source.track_id(0).unwrap(), kind, 0).unwrap();
    let mut dest = ProjectSession::new(ProjectDocument::new());
    let before = dest.document().manifest().clone();
    let stamp = dest.stamp();
    let mut invalid = valid.clone();
    invalid.grain_samples.push(invalid.grain_samples[0].clone());
    let reject = |dest: &mut ProjectSession, preset| {
        let request = Command::ApplyRackPreset {
            target: PresetTarget::NewTrack,
            kind,
            builtin_kind: 3,
            preset: std::sync::Arc::new(preset),
        };
        assert!(dest.apply(stamp, &[request]).is_err());
        assert_eq!(dest.document().manifest(), &before);
        assert_eq!(dest.stamp(), stamp);
    };
    reject(&mut dest, invalid);
    let mut contradictory = valid.clone();
    let mut second = contradictory.grain_samples[0].clone();
    second.chain = 1;
    second.source = Some(GrainSource::Drums);
    contradictory.grain_samples.push(second);
    reject(&mut dest, contradictory);
    for field in 0..6 {
        let mut invalid = valid.clone();
        let row = &mut invalid.grain_samples[0];
        match field {
            0 => row.device_index = -1,
            1 => row.device_index = i32::MIN,
            2 => row.chain = usize::MAX,
            3 => row.sample = usize::MAX,
            4 => row.root_note = 128,
            _ => row.source = Some(GrainSource::Sub),
        }
        reject(&mut dest, invalid);
    }
}

#[test]
fn rack_preset_keeps_embedded_pcm_when_local_grain_synthesis_differs() {
    use ndms_session::preset::{PresetTarget, capture_rack};
    use std::{path::Path, sync::Arc};

    let mut src = ProjectSession::new(grain_rack(true));
    apply(&mut src, Some(1), load(0, GrainSource::Bits));
    apply(
        &mut src,
        Some(1),
        RackEdit::DuplicateChain { chain: 0, index: 1 },
    );
    let kind = DeviceKind::Instrument;
    let mut preset = capture_rack(&src, src.track_id(0).unwrap(), kind, 0).unwrap();
    assert_eq!(preset.samples.len(), 1);

    let (asset, _) = GrainSource::Bits.prepare().unwrap();
    let mut pcm = asset.audio().as_ref().clone();
    let sample = pcm.frames.iter_mut().find(|f| f[0] > 0.05).unwrap();
    sample[0] = f32::from_bits(sample[0].to_bits() + 1);
    let mut wav = Vec::new();
    pcm.write_wav_to(&mut wav, 2).unwrap();
    assert!(preset.samples[0] != wav);
    preset.samples[0] = wav;
    preset.grain_samples[1].root_note = 72;
    drop(src);

    let mut session = ProjectSession::new(grain_rack(true));
    let track = session.track_id(0).unwrap();
    let request = Command::ApplyRackPreset {
        target: PresetTarget::InPlace { track, index: 0 },
        kind,
        builtin_kind: 3,
        preset: Arc::new(preset),
    };
    session.apply(session.stamp(), &[request]).unwrap();
    assert_eq!(
        addresses(&session),
        [(DRUM_BASE - 1, 0), (DRUM_BASE - 1, 1)]
    );
    assert_eq!(table(&session)[1]["rootNote"], 72);
    for row in table(&session).as_array().unwrap() {
        let path = Path::new(row["sample"].as_str().unwrap());
        let (actual, channels) = session.document().resident_sample(path).unwrap();
        assert_eq!(channels, 2);
        assert!(actual.frames == pcm.frames);
        assert!(row.get("ndmsGrainSource").is_none());
    }
    let round_trip = capture_rack(&session, track, kind, 0).unwrap();
    assert!(
        round_trip
            .grain_samples
            .iter()
            .all(|row| row.source.is_none())
    );
    assert_eq!(round_trip.samples.len(), 1);
    let baseline = play(session.document());
    assert!(baseline.iter().flatten().any(|x| x.abs() > 1.0e-6));
    session.undo(session.stamp()).unwrap();
    assert!(table(&session).is_null());
    session.redo(session.stamp()).unwrap();
    assert!(baseline == play(session.document()));
}
