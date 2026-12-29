// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState, grouping::DRUM_BASE};
use ndms_session::preset::GrainSource;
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
