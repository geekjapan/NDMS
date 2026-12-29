// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_instruments::parameter_values;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use serde_json::{Value, json};

fn chain(kind: i32, settings: &[(usize, f32)]) -> Chain {
    let mut values = parameter_values(kind, None).unwrap();
    for &(index, value) in settings {
        values[index] = value;
    }
    Chain {
        instrument: Child {
            kind,
            payload: Payload::Bytes(values.into_iter().flat_map(f32::to_le_bytes).collect()),
            ..Child::default()
        },
        ..Chain::default()
    }
}

fn lane(id: &str, value: f32) -> Value {
    json!({"target":3,"pluginParamId":id,"points":[{"beat":0,"value":value}]})
}

fn song(kind: i32, bytes: &[u8], lanes: &[Value], rate: u32) -> Renderer {
    let (doc, state) = ProjectDocument::new().with_plugin_state(bytes).unwrap();
    let doc = doc
        .with_manifest(json!({"formatVersion":39,"tracks":[{
            "type":1,"instrument":{"kind":kind,"state":state},"automation":lanes,
            "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                "notes":[{"pitch":62,"velocity":1.0,"start":0,"length":0.25}]}]
        }]}))
        .unwrap();
    Renderer::prepare(&doc, rate).unwrap()
}

fn prepare(branch: &Chain, in_rack: bool, mut lanes: Vec<Value>, rate: u32) -> Renderer {
    if in_rack {
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(branch.clone());
        for lane in &mut lanes {
            lane["chain"] = json!(0);
            lane["slot"] = json!(-1);
        }
        song(3, &rack.encode().unwrap(), &lanes, rate)
    } else {
        let child = &branch.instrument;
        song(child.kind, child.payload.bytes().unwrap(), &lanes, rate)
    }
}

#[test]
fn consort_dry_patch_changes_do_not_extend_export() {
    let preset = chain(15, &[(53, 0.)]);
    for rack in [false, true] {
        let dry = prepare(&preset, rack, vec![], 48000).duration_frames();
        for lanes in [
            vec![lane("c1src", 8. / 63.)],
            vec![lane("c12dst", 18. / 63.)],
            vec![lane("c1src", 8. / 63.), lane("c12dst", 18. / 63.)],
            vec![lane("c1src", 8. / 63.), lane("c1dst", 15. / 63.)],
            vec![lane("c1src", 8. / 63.), lane("c1dst", 17. / 63.)],
            vec![
                lane("c1src", 8. / 63.),
                lane("c1dst", 18. / 63.),
                lane("c1amt", 0.5),
            ],
            vec![lane("c1src", 1.), lane("c1dst", 18. / 63.)],
            vec![lane("dlyfb", 1.), lane("arcurve", 0.5)],
        ] {
            let end = prepare(&preset, rack, lanes.clone(), 48000).duration_frames();
            assert_eq!(end, dry, "rack={rack}, {lanes:?}");
        }
    }
}

#[test]
fn pendulum_tails_use_the_saved_partner_and_both_automated_values_once() {
    for rate in [44100, 48000, 96000] {
        for (saved, lanes) in [
            ([0., 0.65], vec![lane("notelen", 0.75)]),
            ([0.75, 0.], vec![lane("release", 0.65)]),
            ([1., 1.], vec![lane("notelen", 0.75), lane("release", 0.65)]),
        ] {
            let expected = chain(8, &[(6, 0.), (9, 0.75), (12, 0.65)]);
            let desired = prepare(&expected, false, vec![], rate).duration_frames();
            let initial = chain(8, &[(6, 0.), (9, saved[0]), (12, saved[1])]);
            for rack in [false, true] {
                let actual = prepare(&initial, rack, lanes.clone(), rate).duration_frames();
                assert_eq!(actual, desired, "rate={rate}, rack={rack}, {lanes:?}");
            }
        }
    }
}

#[test]
fn pendulum_strike_keeps_its_gate_when_release_increases_afterwards() {
    let base = chain(8, &[(6, 0.), (9, 0.), (12, 0.)]);
    let mut gate = lane("notelen", 0.8);
    gate["points"][0]["beat"] = json!(0.01);
    gate["points"]
        .as_array_mut()
        .unwrap()
        .push(json!({"beat":0.1,"value":0.}));
    let mut release = lane("release", 0.);
    release["points"]
        .as_array_mut()
        .unwrap()
        .push(json!({"beat":0.24,"value":0.8}));
    for rack in [false, true] {
        let mut renderer = prepare(&base, rack, vec![gate.clone(), release.clone()], 48000);
        let end = renderer.duration_frames() as usize;
        assert!((95_000..98_000).contains(&end), "{end}");
        let audio = renderer.render(end, 97).unwrap();
        assert!(
            audio.frames[47000..]
                .iter()
                .flatten()
                .any(|s| s.abs() > 0.001)
        );
        assert_eq!(audio.frames.last(), Some(&[0.; 2]));
    }
}

#[test]
fn inverted_rack_macro_combines_with_the_right_chain_and_restored_macro() {
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(chain(8, &[(9, 0.), (12, 0.)]));
    rack.chains.push(chain(15, &[(53, 0.62)]));
    rack.mappings = [9, 12]
        .into_iter()
        .enumerate()
        .map(|(i, parameter)| MacroMapping {
            macro_index: i as i32,
            chain: 0,
            device: -1,
            parameter,
            min: 1.,
            max: 0.,
            curve: 0,
        })
        .collect();
    rack.macro_values[0] = 1.;
    rack.macro_values[1] = 0.25;
    let mut control = lane("macro1", 1.);
    control["points"]
        .as_array_mut()
        .unwrap()
        .push(json!({"beat":0.1,"value":0.125}));
    let end = song(3, &rack.encode().unwrap(), &[control], 48000).duration_frames();
    rack.macro_values[0] = 0.125;
    let expected = song(3, &rack.encode().unwrap(), &[], 48000).duration_frames();
    assert_eq!(end, expected);
}
