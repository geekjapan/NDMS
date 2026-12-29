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
    song_at((120., 0.25), kind, bytes, lanes, rate)
}

fn song_at(
    (bpm, beats): (f64, f64),
    kind: i32,
    bytes: &[u8],
    lanes: &[Value],
    rate: u32,
) -> Renderer {
    let (doc, state) = ProjectDocument::new().with_plugin_state(bytes).unwrap();
    let doc = doc
        .with_manifest(
            json!({"formatVersion":39,"transport":{"bpm":bpm},"tracks":[{
                "type":1,"instrument":{"kind":kind,"state":state},"automation":lanes,
                "midiClips":[{"startBeat":0,"lengthBeats":beats,
                    "notes":[{"pitch":62,"velocity":1.0,"start":0,"length":beats}]}]
            }]}),
        )
        .unwrap();
    Renderer::prepare(&doc, rate).unwrap()
}

fn prepare(branch: &Chain, in_rack: bool, lanes: Vec<Value>, rate: u32) -> Renderer {
    prepare_at((120., 0.25), branch, in_rack, lanes, rate)
}

fn prepare_at(
    song: (f64, f64),
    branch: &Chain,
    in_rack: bool,
    mut lanes: Vec<Value>,
    rate: u32,
) -> Renderer {
    if in_rack {
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(branch.clone());
        for lane in &mut lanes {
            lane["chain"] = json!(0);
            lane["slot"] = json!(-1);
        }
        song_at(song, 3, &rack.encode().unwrap(), &lanes, rate)
    } else {
        let child = &branch.instrument;
        song_at(
            song,
            child.kind,
            child.payload.bytes().unwrap(),
            &lanes,
            rate,
        )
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

#[test]
fn consort_delay_follows_saved_and_moving_jacks_and_keeps_the_last_echo() {
    // A digital echo with no feedback arrives long after the dry source is silent.
    let settings = [
        (6, 0.),
        (53, 0.),
        (54, 0.6), // A positive square LFO throughout the echo.
        (55, 0.),
        (61, 1.),
        (62, 0.5),
        (63, 0.),
        (66, 1.),
        (109, 1. / 63.),
    ];
    let base = chain(15, &settings);
    let dry = prepare(&base, false, vec![], 48000).duration_frames();
    for rack in [false, true] {
        for lanes in [
            vec![lane("dlymix", 1.)],
            vec![lane("c1dst", 18. / 63.), lane("c1amt", 1.)],
            vec![
                lane("c12src", 1. / 63.),
                lane("c12dst", 18. / 63.),
                lane("c12amt", 1.),
            ],
        ] {
            let mut renderer = prepare(&base, rack, lanes, 48000);
            let end = renderer.duration_frames();
            assert_eq!(end, dry + 72000);
            let audio = renderer.render(end as usize, 113).unwrap();
            assert!(
                audio.frames[72000..78000]
                    .iter()
                    .flatten()
                    .any(|s| s.abs() > 0.001)
            );
            assert_eq!(audio.frames.last(), Some(&[0.; 2]));
        }
    }
    let mut ramp = lane("c1dst", 17. / 63.);
    ramp["points"]
        .as_array_mut()
        .unwrap()
        .push(json!({"beat":1.,"value":19. / 63.}));
    assert!(prepare(&base, false, vec![ramp], 48000).duration_frames() >= dry + 72000);
}

#[test]
fn consort_simultaneous_release_and_echo_match_the_same_saved_patch() {
    let mut both = lane("dlymix", 1.);
    both["suppressRead"] = json!(true);
    for rate in [44100, 96000] {
        let base = chain(15, &[(53, 0.), (63, 0.)]);
        let expected = chain(
            15,
            &[(53, 0.65), (61, 0.5), (62, 0.6), (63, 0.2), (64, 0.8)],
        );
        let dry = prepare(&base, false, vec![], rate).duration_frames();
        let wet = prepare(&expected, false, vec![], rate).duration_frames();
        assert!(wet > dry + u64::from(rate));
        let lanes = vec![
            lane("dlytime", 0.5),
            lane("dlyspacing", 0.6),
            lane("dlymix", 0.8),
            lane("dlyfb", 0.2),
            lane("arelease", 0.65),
        ];
        for rack in [false, true] {
            assert_eq!(
                prepare(&base, rack, lanes.clone(), rate).duration_frames(),
                wet
            );
            assert_eq!(
                prepare(&base, rack, vec![both.clone()], rate).duration_frames(),
                dry
            );
            let off = vec![lane("dlymix", 0.), lane("arelease", 0.)];
            assert_eq!(prepare(&expected, rack, off, rate).duration_frames(), dry);
        }
    }
}

#[test]
fn nested_drum_macro_keeps_parallel_sources_and_serial_reverb() {
    let mut drum = RackState::empty(RackKind::Drum);
    let mut pad = chain(8, &[(9, 0.), (12, 0.)]);
    pad.trigger = 62;
    pad.effects.push(Child {
        kind: 2,
        ..Child::default()
    });
    drum.chains.push(pad);
    let mapping = MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -1,
        parameter: 12,
        min: 0.,
        max: 1.,
        curve: 0,
    };
    drum.mappings.push(mapping);
    let mut outer = RackState::empty(RackKind::Instrument);
    outer.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    outer.chains.push(chain(0, &[]));
    outer.mappings.push(MacroMapping {
        parameter: 0,
        ..mapping
    });
    let render = |value: f32, lanes: &[Value]| {
        let mut rack = outer.clone();
        rack.macro_values[0] = value;
        song(3, &rack.encode().unwrap(), lanes, 48000).duration_frames()
    };
    let expected = render(0.8, &[]);
    assert!(expected > render(0., &[]) + 40000);
    assert_eq!(render(0., &[lane("macro1", 0.8)]), expected);
}

#[test]
fn rack_release_replaces_the_source_once_before_parallel_chains_are_combined() {
    let operator = chain(9, &[]);
    let alone = prepare(&operator, false, vec![lane("drel", 0.8)], 48000).duration_frames();
    let child = prepare(&operator, true, vec![lane("drel", 0.8)], 48000).duration_frames();
    assert_eq!(child, alone);
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(operator);
    rack.chains.push(chain(8, &[(9, 1.), (12, 1.)]));
    let bytes = rack.encode().unwrap();
    let mut release = lane("drel", 0.8);
    release["chain"] = json!(0);
    release["slot"] = json!(-1);
    let other = song(3, &bytes, &[], 48000).duration_frames();
    assert_eq!(
        song(3, &bytes, &[release], 48000).duration_frames(),
        other.max(alone)
    );
}

#[test]
fn consort_disjoint_patches_do_not_invent_a_delay_between_steps() {
    let preset = chain(15, &[(53, 0.), (63, 0.4), (64, 0.)]);
    let step = |id, before: f32, after: f32| {
        let mut change = lane(id, before);
        change["points"] = json!([
            {"beat": 0., "value": before},
            {"beat": 0.125, "value": before},
            {"beat": 0.125, "value": after},
        ]);
        change
    };
    for rack in [false, true] {
        let dry = prepare(&preset, rack, vec![], 48000).duration_frames();
        let source = step("c12src", 8. / 63., 0.);
        let mix = step("c12dst", 0., 18. / 63.);
        for lanes in [
            vec![source.clone(), mix.clone()],
            vec![source, lane("c12dst", 18. / 63.), step("c12amt", 0.5, 0.75)],
            vec![
                lane("c12src", 8. / 63.),
                mix.clone(),
                step("c12amt", 0.75, 0.5),
            ],
        ] {
            assert_eq!(prepare(&preset, rack, lanes, 48000).duration_frames(), dry);
        }
        let joined = vec![step("c12src", 0., 8. / 63.), mix];
        assert!(prepare(&preset, rack, joined, 48000).duration_frames() > dry + 48000);
    }
}

#[test]
fn consort_inverted_macro_crossfade_can_connect_jacks_but_a_jump_cannot() {
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(chain(15, &[(53, 0.), (63, 0.), (64, 0.)]));
    for (parameter, min, max) in [(109, 20. / 63., 0.), (110, 0., 18. / 63.)] {
        rack.mappings.push(MacroMapping {
            macro_index: 0,
            chain: 0,
            device: -1,
            parameter,
            min,
            max,
            curve: 0,
        });
    }
    let bytes = rack.encode().unwrap();
    let dry = song(3, &bytes, &[], 48000).duration_frames();
    let mut control = lane("macro1", 0.);
    control["points"] =
        json!([{"beat":0.,"value":0.},{"beat":0.25,"value":0.},{"beat":0.25,"value":1.}]);
    assert_eq!(
        song(3, &bytes, &[control.clone()], 48000).duration_frames(),
        dry
    );
    control["points"].as_array_mut().unwrap().remove(1);
    assert!(song(3, &bytes, &[control], 48000).duration_frames() > dry);
}

/// A recorded Reset is one frame long at the rate it was recorded at (`trigger_return` in the
/// desktop's `record/parameters.rs`). At another rate or tempo it can fall between two frames.
#[test]
fn a_recorded_pendulum_reset_is_heard_at_every_rate_and_tempo() {
    let preset = chain(8, &[]);
    let play = |rack: bool, bpm: f64, rate: u32, pulse: Option<(f64, f64)>| {
        let points = match pulse {
            Some((start, end)) => json!([
                {"beat":0,"value":0}, {"beat":start,"value":0},
                {"beat":start,"value":1}, {"beat":end,"value":0}
            ]),
            None => json!([{"beat":0,"value":0}]),
        };
        let lane = json!({"target":3,"pluginParamId":"reset","points":points});
        let mut renderer = prepare_at((bpm, 2.), &preset, rack, vec![lane], rate);
        let mut sound = vec![[0.; 2]; (1.5 * 60. / bpm * f64::from(rate)) as usize];
        renderer.process(&mut sound);
        sound
    };
    let mut silent = Vec::new();
    for rack in [false, true] {
        for (recorded, played) in [(48_000, 48_000), (96_000, 44_100), (44_100, 96_000)] {
            for (recorded_bpm, bpm) in [(120., 120.), (90., 174.)] {
                let frame = bpm / 60. / f64::from(played);
                let without = play(rack, bpm, played, None);
                for step in 0..6 {
                    let start = 0.1 + f64::from(step) * 0.00137;
                    let end = start + recorded_bpm / 60. / f64::from(recorded);
                    let heard = play(rack, bpm, played, Some((start, end)));
                    let at = (start / frame).ceil() * frame;
                    let exact = play(rack, bpm, played, Some((at, at + frame)));
                    assert_ne!(exact, without, "the reference reset is audible");
                    if heard != exact {
                        silent.push((rack, recorded, played, bpm, step, heard == without));
                    }
                }
            }
        }
    }
    assert!(silent.is_empty(), "{} of 72: {silent:?}", silent.len());
}
