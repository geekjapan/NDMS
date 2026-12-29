// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_project::ProjectDocument;
use ndms_racks::links::{
    LinkOwner, duplicate_chain, duplicate_child, nested_cc_routes, nested_sidechains, remap_chains,
    remap_children, validate,
};
use ndms_racks::{Chain, Child, Payload, RackError, RackKind, RackState};
use serde_json::{Value, json};

fn child(kind: i32) -> Child {
    Child {
        kind,
        ..Child::default()
    }
}

fn make_rack(kind: RackKind, chains: Vec<Chain>) -> RackState {
    let mut rack = RackState::empty(kind);
    rack.chains = chains;
    rack
}

fn instrument_chain() -> Chain {
    Chain {
        instrument: child(0),
        effects: vec![child(1)],
        midi: vec![child(0)],
        ..Chain::default()
    }
}

fn project(manifest: &Value) -> (tempfile::TempDir, ProjectDocument) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(dir.path()).unwrap();
    (dir, document)
}

#[test]
fn legacy_track_routes_and_v25_child_routes_resolve_after_reload() {
    let legacy = json!({
        "formatVersion":24,
        "tracks":[
            {"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":1}],
                "modulators":[{"id":17}],"cvLinks":[
                    {"source":17,"targetTrack":1,"targetKind":1,"param":5},
                    {"sourceKind":1,"sourceDevice":0,"sourceParam":1,"targetTrack":-1,"device":0,"param":2}
                ]},
            {"type":1,"instrument":{"kind":0}}
        ]
    });
    let (_legacy_root, old) = project(&legacy);
    assert_eq!(old.original_version(), 24);
    validate(old.manifest(), |_, _| None).unwrap();

    let v25 = json!({
        "formatVersion":25,
        "tracks":[
            {"type":1,"instrument":{"kind":3},
                "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":1,"part":0,"tapPre":true,"gainDb":-3,"mix":0.25}],
                "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":2,"depth":0.5}],
                "cvLinks":[{"sourceKind":1,"sourceDevice":-1,"sourceChain":0,"sourceSlot":0,"sourceParam":1,
                    "targetTrack":1,"targetKind":1,"device":-100000,"targetChain":0,"targetSlot":-1,"param":5}]},
            {"type":1,"instrument":{"kind":3},
                "modulators":[{"id":3}],"cvLinks":[{"source":3,"targetTrack":-2,"device":0,"param":0}]}
        ],
        "master":{"devices":[{"builtinKind":4}]}
    });
    let mut carrier = instrument_chain();
    carrier.instrument.kind = 4;
    carrier.instrument.payload = Payload::Rack(Box::new(make_rack(
        RackKind::Drum,
        vec![instrument_chain()],
    )));
    let racks = [
        make_rack(RackKind::Instrument, vec![instrument_chain()]),
        make_rack(RackKind::Instrument, vec![carrier]),
    ];
    let resolve = |owner, host| match (owner, host) {
        (LinkOwner::Track(index), -1) => racks.get(index),
        _ => None,
    };
    let (_dir, document) = project(&v25);
    assert_eq!(document.original_version(), 25);
    validate(document.manifest(), resolve).unwrap();
    let (_copy_root, copied) = project(document.manifest());
    validate(copied.manifest(), resolve).unwrap();
    let bus = &copied.manifest()["tracks"][0];
    let key = nested_sidechains(bus).unwrap()[0];
    assert_eq!((key.host, key.source, key.part), (-1, Some(1), Some(0)));
    assert!(key.tap_pre);
    assert_eq!((key.gain_db, key.mix), (-3.0, 0.25));
    let cc = nested_cc_routes(bus).unwrap()[0];
    assert_eq!(
        (cc.dest_device, cc.dest_chain, cc.param, cc.depth),
        (-1, Some(0), 2, 0.5)
    );
}

fn editable_manifest() -> Value {
    json!({
        "formatVersion":39,
        "tracks":[
            {"type":1,"instrument":{"kind":3},
                "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":1,"tag":"key"}],
                "nestedCcRoutes":[
                    {"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":2,"depth":0.6},
                    {"host":-1,"chain":0,"index":1,"destDevice":-1,"destChain":1,"destSlot":0,"param":2},
                    {"host":-1,"chain":1,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":2}
                ],
                "midiEffects":[{"kind":0,"ccDestDevice":-1,"ccDestChain":1,"ccDestSlot":0,"ccDestParam":2}],
                "automation":[{"target":2,"deviceIndex":-1,"chain":1,"slot":0,"paramIndex":3}],
                "cvLinks":[{"sourceKind":1,"sourceDevice":-1,"sourceChain":0,"sourceSlot":0,"sourceParam":1,
                    "targetKind":1,"device":-1,"targetChain":1,"targetSlot":-1,"param":5}]},
            {"type":1,"instrument":{"kind":0},
                "devices":[{"builtinKind":1,"sidechainSource":0,"sidechainPart":1}],
                "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":0,"part":1}],
                "modulators":[{"id":8}],
                "cvLinks":[{"source":8,"targetTrack":0,"targetKind":0,"device":-100001,"targetChain":1,"targetSlot":0,"param":3}]}
        ],
        "master":{"devices":[{"builtinKind":5}],"nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":0,"part":1}]}
    })
}

#[test]
fn duplicate_copies_keys_and_arp_routes_and_preserves_existing_cv_identity() {
    let mut manifest = editable_manifest();
    duplicate_chain(&mut manifest, LinkOwner::Track(0), -1, 0, 2).unwrap();
    let owner = &manifest["tracks"][0];
    assert_eq!(owner["nestedSidechains"].as_array().unwrap().len(), 2);
    assert_eq!(owner["nestedSidechains"][0]["chain"], 0);
    assert_eq!(owner["nestedSidechains"][1]["chain"], 1);
    assert_eq!(owner["nestedSidechains"][1]["tag"], "key");
    let routes = nested_cc_routes(owner).unwrap();
    let addresses = routes
        .iter()
        .map(|route| (route.chain, route.index, route.dest_chain))
        .collect::<Vec<_>>();
    assert_eq!(
        addresses,
        [
            (0, 0, Some(0)),
            (0, 1, Some(2)),
            (2, 0, Some(0)),
            (1, 0, Some(1)),
            (1, 1, Some(2))
        ]
    );
    assert_eq!(owner["cvLinks"].as_array().unwrap().len(), 1);
    assert_eq!(owner["cvLinks"][0]["targetChain"], 2);
    assert_eq!(owner["midiEffects"][0]["ccDestChain"], 2);
    assert_eq!(owner["automation"][0]["chain"], 2);
    assert_eq!(manifest["tracks"][1]["devices"][0]["sidechainPart"], 2);
    assert_eq!(manifest["tracks"][1]["nestedSidechains"][0]["part"], 2);
    assert_eq!(manifest["master"]["nestedSidechains"][0]["part"], 2);
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["device"], -100002);
    manifest["tracks"][0]["nestedSidechains"][1]["tag"] = json!("changed");
    assert_eq!(manifest["tracks"][0]["nestedSidechains"][0]["tag"], "key");
}

#[test]
fn remap_is_reversible_and_deleting_a_chain_marks_incoming_keys_missing() {
    let mut manifest = editable_manifest();
    let original = manifest.clone();
    let owner = LinkOwner::Track(0);
    remap_chains(&mut manifest, owner, -1, &[Some(1), Some(0)]).unwrap();
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["device"], -100000);
    remap_chains(&mut manifest, owner, -1, &[Some(1), Some(0)]).unwrap();
    assert_eq!(manifest, original);

    remap_chains(&mut manifest, owner, -1, &[Some(0), None]).unwrap();
    let rack_bus = &manifest["tracks"][0];
    assert_eq!(rack_bus["cvLinks"], json!([]));
    assert_eq!(rack_bus["nestedCcRoutes"].as_array().unwrap().len(), 1);
    assert_eq!(rack_bus["midiEffects"][0]["ccDestDevice"], -1);
    assert!(rack_bus["midiEffects"][0]["ccDestChain"].is_null());
    assert_eq!(rack_bus["automation"], json!([]));
    let external = &manifest["tracks"][1];
    assert_eq!(external["devices"][0]["sidechainSource"], 0);
    assert_eq!(external["devices"][0]["sidechainPart"], -2);
    assert_eq!(external["nestedSidechains"][0]["source"], 0);
    assert_eq!(external["nestedSidechains"][0]["part"], -2);
    assert_eq!(external["cvLinks"], json!([]));
    assert_eq!(manifest["master"]["nestedSidechains"][0]["source"], 0);
    assert_eq!(manifest["master"]["nestedSidechains"][0]["part"], -2);
}

#[test]
fn validates_midi_host_parameter_bounds_and_atomic_failure() {
    let audio = make_rack(
        RackKind::Audio,
        vec![Chain {
            effects: vec![child(1)],
            ..Chain::default()
        }],
    );
    let midi = make_rack(
        RackKind::Midi,
        vec![Chain {
            midi: vec![child(0)],
            ..Chain::default()
        }],
    );
    let mut manifest = json!({
        "tracks":[{"type":1,"midiEffects":[{"kind":6}],"devices":[{"builtinKind":5}],
            "nestedCcRoutes":[{"host":-1000,"chain":0,"index":0,"destDevice":0,"destChain":0,"destSlot":0,"param":0}]}]
    });
    let resolve = |owner, host| match (owner, host) {
        (LinkOwner::Track(0), -1000) => Some(&midi),
        (LinkOwner::Track(0), 0) => Some(&audio),
        _ => None,
    };
    validate(&manifest, resolve).unwrap();
    manifest["tracks"][0]["nestedCcRoutes"][0]["param"] = json!(10000);
    assert!(matches!(
        validate(&manifest, resolve),
        Err(RackError::Invalid("rack link parameter index"))
    ));
    manifest["tracks"][0]["nestedCcRoutes"][0]["param"] = json!(0);
    manifest["tracks"][0]["nestedCcRoutes"][0]["destSlot"] = json!(-1);
    assert!(validate(&manifest, resolve).is_err());

    let mut manifest = editable_manifest();
    manifest["tracks"][1]["cvLinks"][0]["targetTrack"] = json!("bad");
    let before = manifest.clone();
    assert!(remap_chains(&mut manifest, LinkOwner::Track(0), -1, &[Some(1), Some(0)]).is_err());
    assert!(duplicate_chain(&mut manifest, LinkOwner::Track(0), -1, 0, 2).is_err());
    assert_eq!(manifest, before);
}

#[test]
fn audio_child_copy_moves_incoming_links_and_clones_only_its_sidechain() {
    let mut manifest = json!({
        "tracks": [
            {"type":1,"instrument":{"kind":3},
                "nestedSidechains":[{"host":-1,"chain":0,"slot":1,"source":1,"tag":["opaque"]}],
                "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":1,"param":2}],
                "midiEffects":[{"kind":0,"ccDestDevice":-1,"ccDestChain":0,"ccDestParam":2}],
                "automation":[
                    {"target":2,"deviceIndex":-1,"chain":0,"slot":1,"paramIndex":3,"tag":"lane"},
                    {"target":2,"deviceIndex":0,"paramIndex":2}
                ],
                "cvLinks":[{"sourceKind":1,"sourceDevice":-1,"sourceChain":0,"sourceSlot":1,"sourceParam":1,
                    "device":-1,"targetChain":0,"targetSlot":0,"param":5}]},
            {"type":1,"modulators":[{"id":8}],
                "cvLinks":[{"source":8,"targetTrack":0,"device":-1,"targetChain":0,"targetSlot":0,"param":3}]}
        ]
    });
    let owner = LinkOwner::Track(0);
    duplicate_child(&mut manifest, owner, -1, 0, false, 1, 0, 2).unwrap();
    let track = &manifest["tracks"][0];
    assert_eq!(track["nestedSidechains"][0]["slot"], 2);
    assert_eq!(track["nestedSidechains"][1]["slot"], 0);
    assert_eq!(track["nestedSidechains"][1]["tag"], json!(["opaque"]));
    assert_eq!(track["nestedCcRoutes"].as_array().unwrap().len(), 1);
    assert_eq!(track["nestedCcRoutes"][0]["destSlot"], 2);
    assert_eq!(track["midiEffects"][0]["ccDestSlot"], 1);
    assert_eq!(track["cvLinks"][0]["sourceSlot"], 2);
    assert_eq!(track["automation"][0]["slot"], 2);
    assert_eq!(track["automation"][0]["tag"], "lane");
    assert_eq!(track["automation"].as_array().unwrap().len(), 2);
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["targetSlot"], 1);

    remap_children(&mut manifest, owner, -1, 0, false, &[None, Some(0), None]).unwrap();
    let track = &manifest["tracks"][0];
    assert_eq!(track["nestedCcRoutes"], json!([]));
    assert_eq!(track["nestedSidechains"], json!([]));
    assert_eq!(track["cvLinks"], json!([]));
    assert_eq!(track["midiEffects"][0]["ccDestSlot"], 0);
    assert_eq!(
        track["automation"],
        json!([{"target":2,"deviceIndex":0,"paramIndex":2}])
    );
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["targetSlot"], 0);
}

#[test]
fn midi_child_edits_keep_encoded_slots_and_copy_the_arp_target() {
    let mut manifest = json!({
        "tracks": [
            {"type":1,"midiEffects":[{"kind":6}],
                "devices":[{"builtinKind":1}],
                "nestedCcRoutes":[{"host":-1000,"chain":0,"index":0,"destDevice":0,"param":2,"depth":0.5}],
                "automation":[{"target":4,"deviceIndex":-1000,"chain":0,"slot":-1001,"paramIndex":3}]},
            {"type":1,"modulators":[{"id":8}],
                "cvLinks":[{"source":8,"targetTrack":0,"targetKind":2,"device":-1000,"targetChain":0,"targetSlot":-1000,"param":3}]}
        ]
    });
    let owner = LinkOwner::Track(0);
    remap_children(&mut manifest, owner, -1000, 0, true, &[Some(1), Some(0)]).unwrap();
    assert_eq!(manifest["tracks"][0]["nestedCcRoutes"][0]["index"], 1);
    assert_eq!(manifest["tracks"][0]["automation"][0]["slot"], -1000);
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["targetSlot"], -1001);
    duplicate_child(&mut manifest, owner, -1000, 0, true, 1, 1, 2).unwrap();
    let track = &manifest["tracks"][0];
    assert_eq!(track["nestedCcRoutes"][0]["index"], 2);
    assert_eq!(track["nestedCcRoutes"][1]["index"], 1);
    assert_eq!(track["nestedCcRoutes"][1]["destDevice"], 0);
    assert_eq!(track["nestedCcRoutes"][1]["depth"], 0.5);
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["targetSlot"], -1002);
    let before = manifest.clone();
    assert!(
        remap_children(
            &mut manifest,
            owner,
            -1000,
            0,
            true,
            &[Some(1), Some(1), Some(2)]
        )
        .is_err()
    );
    assert!(duplicate_child(&mut manifest, owner, -1000, 0, false, 1, 1, 2).is_err());
    assert_eq!(manifest, before);
}

#[test]
fn cross_chain_transfer_keeps_audio_and_midi_routes_attached() {
    let mut manifest = json!({"tracks": [
        {
            "type":1, "instrument":{"kind":3},
            "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":1}],
            "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,
                "destSlot":0,"param":2}],
            "midiEffects":[{"kind":0,"ccDestDevice":-1,"ccDestChain":0,"ccDestSlot":0,"ccDestParam":1}],
            "automation":[{"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":3},
                {"target":4,"deviceIndex":-1,"chain":0,"slot":-1001,"paramIndex":2}],
            "cvLinks":[{"sourceKind":1,"sourceDevice":-1,"sourceChain":0,"sourceSlot":0,
                "sourceParam":1,"device":-1,"targetChain":0,"targetSlot":1,"param":5}]
        },
        {"type":0,"modulators":[{"id":8}],"cvLinks":[{"source":8,"targetTrack":0,"device":-1,
            "targetChain":0,"targetSlot":0,"param":3}]}
    ]});
    let owner = LinkOwner::Track(0);
    ndms_racks::links::transfer_child(&mut manifest, owner, -1, 0, false, 0, 2, (1, 2)).unwrap();
    ndms_racks::links::transfer_child(&mut manifest, owner, -1, 0, true, 0, 2, (1, 1)).unwrap();
    let track = &manifest["tracks"][0];
    assert_eq!(track["nestedSidechains"][0]["chain"], 1);
    assert_eq!(track["nestedSidechains"][0]["slot"], 2);
    assert_eq!(track["nestedCcRoutes"][0]["chain"], 1);
    assert_eq!(track["nestedCcRoutes"][0]["index"], 1);
    assert_eq!(track["nestedCcRoutes"][0]["destChain"], 1);
    assert_eq!(track["nestedCcRoutes"][0]["destSlot"], 2);
    assert_eq!(track["midiEffects"][0]["ccDestChain"], 1);
    assert_eq!(track["midiEffects"][0]["ccDestSlot"], 2);
    assert_eq!(track["automation"][0]["chain"], 1);
    assert_eq!(track["automation"][0]["slot"], 2);
    assert_eq!(track["automation"][1]["chain"], 0);
    assert_eq!(track["automation"][1]["slot"], -1000);
    assert_eq!(track["cvLinks"][0]["sourceChain"], 1);
    assert_eq!(track["cvLinks"][0]["sourceSlot"], 2);
    assert_eq!(track["cvLinks"][0]["targetSlot"], 0);
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["targetChain"], 1);
    assert_eq!(manifest["tracks"][1]["cvLinks"][0]["targetSlot"], 2);
    let before = manifest.clone();
    assert!(
        ndms_racks::links::transfer_child(&mut manifest, owner, -1, 0, false, 0, 1, (0, 1))
            .is_err()
    );
    assert_eq!(manifest, before);

    manifest["tracks"][0]["nestedSidechains"] = json!([
        {"host":-1,"chain":1,"slot":2,"source":1},
        {"host":-1,"chain":1,"slot":2,"source":1,"tapPre":true}
    ]);
    let ambiguous = manifest.clone();
    assert!(
        ndms_racks::links::transfer_child(&mut manifest, owner, -1, 1, false, 2, 3, (0, 1))
            .is_err()
    );
    assert_eq!(manifest, ambiguous);
}

#[test]
fn duplicating_or_removing_outer_chains_updates_nested_drum_addresses() {
    let owner = LinkOwner::Track(0);
    let mut manifest = json!({
        "tracks":[
            {"nestedSidechains":[
                {"host":-100000,"chain":3,"slot":0,"source":1},
                {"host":-100001,"chain":2,"slot":1,"source":1}
             ],
             "nestedCcRoutes":[
                {"host":-1,"chain":0,"index":0,"destDevice":-100000,"destChain":3,"destSlot":0,"param":0},
                {"host":-1,"chain":1,"index":0,"destDevice":-100001,"destChain":2,"destSlot":1,"param":0}
             ],
             "automation":[
                {"target":2,"deviceIndex":-100000,"chain":3,"slot":0,"paramIndex":0},
                {"target":2,"deviceIndex":-100001,"chain":2,"slot":1,"paramIndex":0}
             ],
             "midiEffects":[{"kind":0,"ccDestDevice":-100001,"ccDestChain":2,"ccDestSlot":1,"ccDestParam":0}]},
            {}
        ]
    });
    let lanes = |manifest: &Value| -> Vec<_> {
        let rows = manifest["tracks"][0]["automation"].as_array().unwrap();
        rows.iter()
            .map(|lane| ["deviceIndex", "chain", "slot"].map(|field| lane[field].as_i64().unwrap()))
            .collect()
    };
    duplicate_chain(&mut manifest, owner, -1, 0, 2).unwrap();
    // The lanes stay with the source. A copy starts without automation.
    assert_eq!(lanes(&manifest), [[-100000, 3, 0], [-100002, 2, 1]]);
    let bus = &manifest["tracks"][0];
    let sidechains = nested_sidechains(bus).unwrap();
    assert_eq!(
        sidechains
            .iter()
            .map(|route| (route.host, route.chain))
            .collect::<Vec<_>>(),
        [(-100000, 3), (-100002, 2), (-100001, 3)]
    );
    let cc = nested_cc_routes(bus).unwrap();
    assert_eq!(
        cc.iter()
            .map(|route| (route.chain, route.dest_device, route.dest_chain))
            .collect::<Vec<_>>(),
        [
            (0, -100000, Some(3)),
            (2, -100002, Some(2)),
            (1, -100001, Some(3))
        ]
    );
    assert_eq!(bus["midiEffects"][0]["ccDestDevice"], -100002);

    remap_chains(&mut manifest, owner, -1, &[Some(0), Some(1), None]).unwrap();
    assert_eq!(lanes(&manifest), [[-100000, 3, 0]]);
    let bus = &manifest["tracks"][0];
    let sidechains = nested_sidechains(bus).unwrap();
    assert_eq!(
        sidechains
            .iter()
            .map(|route| route.host)
            .collect::<Vec<_>>(),
        [-100000, -100001]
    );
    // An edit of the pads moves the lanes inside that rack alone.
    let pads = [Some(0), Some(2), Some(3), Some(1)];
    remap_chains(&mut manifest, owner, -100000, &pads).unwrap();
    assert_eq!(lanes(&manifest), [[-100000, 1, 0]]);
    let pads = [Some(0), None, Some(1), Some(2)];
    remap_chains(&mut manifest, owner, -100000, &pads).unwrap();
    assert_eq!(lanes(&manifest), [[0; 3]; 0]);
    let cc = nested_cc_routes(bus).unwrap();
    assert_eq!(
        cc.iter().map(|route| route.dest_device).collect::<Vec<_>>(),
        [-100000, -100001]
    );
    assert!(bus["midiEffects"][0]["ccDestChain"].is_null());
    assert_eq!(bus["midiEffects"][0]["ccDestParam"], -1);
}
