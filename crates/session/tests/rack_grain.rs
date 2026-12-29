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
