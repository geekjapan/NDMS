// SPDX-License-Identifier: AGPL-3.0-only

use super::super::Graph;
use super::{ProjectDocument, ProjectSession, Surface, egui, fs, json};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use std::collections::BTreeSet;

fn fixture(rack: &RackState) -> ProjectDocument {
    let (doc, path) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = match rack.kind {
        RackKind::Midi => json!([
            {"name":"Keys","type":1,"midiEffects":[{"kind":6,"name":"Split","state":path}],"instrument":{"kind":0}},
            {"name":"Receiver","type":1,"midiFromTracks":[0],"instrument":{"kind":0}}
        ]),
        RackKind::Audio => {
            json!([{"name":"Bus","type":0,"devices":[{"builtinKind":5,"name":"Split","state":path}]}])
        }
        _ => json!([{"name":"Keys","type":1,"instrument":{"kind":3,"name":"Split","state":path}}]),
    };
    doc.with_manifest(manifest).unwrap()
}

fn routes(session: &ProjectSession) -> BTreeSet<(String, String)> {
    let graph = Graph::read(session, &super::super::super::strips(session), None);
    let key = |id| {
        graph
            .nodes
            .iter()
            .find(|node| node.id == id)
            .unwrap()
            .key
            .clone()
    };
    assert_eq!(
        graph
            .nodes
            .iter()
            .map(|n| &n.key)
            .collect::<BTreeSet<_>>()
            .len(),
        graph.nodes.len()
    );
    graph
        .wires
        .iter()
        .map(|wire| (key(wire.from.0), key(wire.to.0)))
        .collect()
}

fn two_chains(kind: RackKind) -> RackState {
    let mut rack = RackState::empty(kind);
    for name in ["Near", "Far"] {
        rack.chains.push(Chain {
            name: name.into(),
            ..Default::default()
        });
    }
    rack
}

#[test]
fn f0317_audio_rack_distinguishes_serial_parallel_selector_and_dry_paths() {
    let mut rack = two_chains(RackKind::Audio);
    rack.chains[0].effects.push(Child {
        kind: 4,
        ..Default::default()
    });
    for mode in [0, 1, 2] {
        rack.mode = mode;
        rack.dry_wet = if mode == 2 { 0.5 } else { 1.0 };
        let session = ProjectSession::new(fixture(&rack));
        let edges = routes(&session);
        let has = |a: &str, b: &str| edges.contains(&(a.into(), b.into()));
        let input = "0/-1/-1/1/0";
        let output = "0/-1/-1/6/0:rack-output:AudioEffect";
        let near = "0/0/0/3/-1";
        let end = "0/0/0/3/-1:out";
        let far = "0/0/1/3/-1";
        assert!(has(input, near));
        assert!(has(near, "0/0/0/1/0"));
        assert!(has("0/0/0/1/0", end));
        assert_eq!(has(end, far), mode == 1);
        assert_eq!(has(input, far), mode != 1);
        assert_eq!(has(end, output), mode != 1);
        assert!(has("0/0/1/3/-1:out", output));
        assert_eq!(has(input, output), mode == 2);
        assert!(has(output, "0/-1/-1/5/-1"));
        assert!(!has(input, "0/-1/-1/5/-1"));
    }
}

#[test]
fn f0317_midi_rack_merges_before_the_local_and_external_instruments() {
    let mut rack = two_chains(RackKind::Midi);
    rack.chains[0].midi.push(Child {
        kind: 0,
        ..Default::default()
    });
    for thru in [false, true] {
        rack.thru = thru;
        let session = ProjectSession::new(fixture(&rack));
        let edges = routes(&session);
        let output = "0/-1/-1/6/0:rack-output:MidiEffect";
        for (a, b) in [
            ("0/-1/-1/2/0", "0/-1000/0/3/-1"),
            ("0/-1000/0/3/-1", "0/-1000/0/2/0"),
            ("0/-1000/0/2/0", "0/-1000/0/3/-1:out"),
            ("0/-1000/0/3/-1:out", output),
            (output, "0/-1/-1/0/-1"),
            (output, "1/-1/-1/0/-1"),
        ] {
            assert!(edges.contains(&(a.into(), b.into())), "{a} to {b}");
        }
        assert_eq!(edges.contains(&("0/-1/-1/2/0".into(), output.into())), thru);
    }
}

#[test]
fn f0317_nested_drums_keep_their_layout_without_changing_track_cards_or_rack_data() {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        name: "Pad A".into(),
        trigger: 36,
        instrument: Child {
            kind: 0,
            ..Default::default()
        },
        ..Default::default()
    });
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        name: "Kit".into(),
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        ..Default::default()
    });
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Rack.nota");
    let doc = ndms_storage::save_as(&fixture(&rack), &path).unwrap();
    let session = ProjectSession::new(doc);
    let edges = routes(&session);
    assert!(edges.contains(&("0/-1/0/0/-1".into(), "0/-100000/0/3/-1".into())));
    assert!(edges.contains(&(
        "0/-100000/0/3/-1:out".into(),
        "0/-1/0/6/-1:rack-output:Instrument".into()
    )));
    let mut canvas = Surface::new(&session);
    let center = canvas.bounds("Pad A").center();
    let to = center + egui::vec2(20., 15.);
    assert!(canvas.drag(&session, center, to).is_empty());
    assert_eq!(canvas.bounds("Pad A").center(), to);
    canvas.click(&session, "Track diagram");
    canvas.frame(&session, vec![]);
    canvas.node("Bypass Split");
    assert!(
        !canvas
            .tree
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Pad A"))
    );
    canvas.studio.save_routing_layout(&session).unwrap();
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(path.join("modular-global-layout.json")).unwrap())
            .unwrap();
    assert!(state["Nodes"]["0/-100000/0/3/-1"].is_array());
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(Surface::new(&reopened).bounds("Pad A").center(), to);
    assert_eq!(
        reopened.document().manifest(),
        session.document().manifest()
    );
    assert!(!session.is_dirty());
}

#[test]
fn f0317_master_rack_is_independent_and_nested_detector_follows_its_child() {
    let mut rack = two_chains(RackKind::Audio);
    rack.chains[0].effects.push(Child {
        kind: 1,
        ..Default::default()
    });
    let doc = fixture(&rack);
    let mut manifest = doc.manifest().clone();
    let detector = json!([{"host":0,"chain":0,"slot":0,"source":1}]);
    manifest["tracks"][0]["nestedSidechains"] = detector.clone();
    manifest["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":0,"name":"Key"}));
    manifest["master"] = json!({"devices":[manifest["tracks"][0]["devices"][0],{"builtinKind":4}],"nestedSidechains":detector});
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let edges = routes(&session);
    for (from, to) in [
        ("1/-1/-1/5/-1", "0/0/0/1/0"),
        ("1/-1/-1/5/-1", "master/0/0/1/0"),
        ("master/-1/-1/1/0", "master/0/1/3/-1"),
        (
            "master/0/1/3/-1:out",
            "master/-1/-1/6/0:rack-output:AudioEffect",
        ),
        (
            "master/-1/-1/6/0:rack-output:AudioEffect",
            "master/-1/-1/1/1",
        ),
    ] {
        assert!(edges.contains(&(from.into(), to.into())), "{from} -> {to}");
    }
}

#[test]
fn f0317_empty_bypassed_rack_and_unreadable_state_keep_the_audio_path() {
    let doc = fixture(&RackState::empty(RackKind::Audio));
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"][0]["bypassed"] = json!(true);
    manifest["tracks"][0]["devices"]
        .as_array_mut()
        .unwrap()
        .push(json!({"builtinKind":5,"state":"missing.bin"}));
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let graph = Graph::read(&session, &super::super::super::strips(&session), None);
    let by_key = |key: &str| graph.nodes.iter().find(|n| n.key == key).unwrap();
    let input = by_key("0/-1/-1/1/0");
    let output = by_key("0/-1/-1/6/0:rack-output:AudioEffect");
    let missing = by_key("0/-1/-1/1/1");
    assert_eq!(graph.rack_details[&missing.id], "Rack unavailable");
    assert_eq!(
        graph
            .wires
            .iter()
            .filter(|w| w.from.0 == input.id && w.to.0 == output.id)
            .count(),
        2
    );
    assert!(
        graph
            .wires
            .iter()
            .any(|w| w.from.0 == output.id && w.to.0 == missing.id)
    );
}

#[test]
fn f0317_nested_detector_uses_the_selected_instrument_part_pre_or_post_effects() {
    let mut rack = two_chains(RackKind::Instrument);
    for chain in &mut rack.chains {
        chain.instrument.kind = 0;
        chain.effects.push(Child {
            kind: 4,
            ..Default::default()
        });
    }
    let mut audio = two_chains(RackKind::Audio);
    audio.chains[0].effects.push(Child {
        kind: 1,
        ..Default::default()
    });
    let (doc, path) = fixture(&rack)
        .with_plugin_state(&audio.encode().unwrap())
        .unwrap();
    for tap in [true, false] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type":0,"name":"Bus","devices":[{"builtinKind":5,"state":path}],
            "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":0,"part":1,"tapPre":tap}]
        }));
        let session = ProjectSession::new(doc.clone().with_manifest(manifest).unwrap());
        let edges = routes(&session);
        let target = "1/0/0/1/0";
        assert_eq!(edges.contains(&("0/-1/1/0/-1".into(), target.into())), tap);
        assert_eq!(
            edges.contains(&("0/-1/1/3/-1:out".into(), target.into())),
            !tap
        );
        assert!(!edges.contains(&("0/-1/-1/5/-1".into(), target.into())));
    }
}
