// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_instruments::with_parameter_value;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use serde_json::{Value, json};

#[path = "../../instruments/tests/rhythm/allocator.rs"]
mod allocator;

fn kit() -> Vec<u8> {
    let mut kit = with_parameter_value(12, None, 1, 0.).unwrap();
    kit[4 + 95 * 4 + 4..].fill(0);
    kit.extend(b"RMC1");
    kit.extend(2_u32.to_le_bytes());
    // Macro 1 controls Kick level. Macro 2 has an inverted decay range.
    for words in [
        [0, 0, u32::MAX, 5, 0, 1_f32.to_bits(), 0],
        [1, 0, u32::MAX, 1, 1_f32.to_bits(), 0, 1],
    ] {
        kit.extend(words.into_iter().flat_map(u32::to_le_bytes));
    }
    kit.extend([0; 32]);
    kit
}

fn song(kind: i32, bytes: &[u8], lanes: Vec<Value>, rate: u32) -> Renderer {
    let (doc, state) = ProjectDocument::new().with_plugin_state(bytes).unwrap();
    let doc = doc
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"instrument":{"kind":kind,"state":state},"automation":lanes,
          "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":[
              {"pitch":36,"velocity":0.7,"start":0,"length":0.125}]}]}]}))
        .unwrap();
    Renderer::prepare(&doc, rate).unwrap()
}

fn lane(id: &str, value: f32) -> Value {
    json!({"target":3,"pluginParamId":id,"points":[{"beat":0,"value":value}]})
}

#[derive(Clone, Copy, Debug)]
enum Route {
    Track,
    Chain,
    Macro,
    Nested,
}

fn via(route: Route, parameter: i32, initial: f32, lane: Option<Value>, rate: u32) -> Renderer {
    let mut state = kit();
    if lane.is_none() {
        state = with_parameter_value(12, Some(&state), parameter as usize, initial).unwrap();
    }
    route_kit(state, route, parameter, initial, lane, rate)
}

fn route_kit(
    state: Vec<u8>,
    route: Route,
    parameter: i32,
    initial: f32,
    lane: Option<Value>,
    rate: u32,
) -> Renderer {
    let mut lanes: Vec<_> = lane.into_iter().collect();
    if matches!(route, Route::Track) {
        return song(12, &state, lanes, rate);
    }
    let nested = matches!(route, Route::Nested);
    let mut rack = RackState::empty(if nested {
        RackKind::Drum
    } else {
        RackKind::Instrument
    });
    rack.chains.push(Chain {
        trigger: if nested { 36 } else { -1 },
        instrument: Child {
            kind: 12,
            payload: Payload::Bytes(state),
            ..Child::default()
        },
        ..Chain::default()
    });
    if matches!(route, Route::Chain) {
        for lane in &mut lanes {
            lane["chain"] = json!(0);
            lane["slot"] = json!(-1);
        }
    } else {
        let mapping = MacroMapping {
            macro_index: 4,
            chain: 0,
            device: -1,
            parameter,
            min: 0.,
            max: 1.,
            curve: 0,
        };
        rack.mappings.push(mapping);
        rack.macro_values[4] = initial;
        if nested {
            let mut outer = RackState::empty(RackKind::Instrument);
            outer.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(rack)),
                    ..Child::default()
                },
                ..Chain::default()
            });
            outer.mappings.push(MacroMapping {
                parameter: 4,
                ..mapping
            });
            outer.macro_values[4] = initial;
            rack = outer;
        }
        for lane in &mut lanes {
            lane["pluginParamId"] = json!("macro5");
        }
    }
    song(3, &rack.encode().unwrap(), lanes, rate)
}

const ROUTES: [Route; 4] = [Route::Track, Route::Chain, Route::Macro, Route::Nested];

#[test]
fn level_changes_on_the_boundaries_of_a_sounding_hit_through_both_racks() {
    let mut step = lane("macro1", 0.8);
    step["points"] = json!([{"beat":0.,"value":0.8},{"beat":0.0625,"value":0.8},{"beat":0.0625,"value":0.},
        {"beat":0.125,"value":0.},{"beat":0.125,"value":0.8}]);
    for route in ROUTES {
        let make = || via(route, 85, 0.8, Some(step.clone()), 48000);
        let mut live = make();
        let mut audio = vec![[0.; 2]; 5120];
        allocator::assert_no_heap(|| {
            for block in audio.chunks_mut(73) {
                live.process(block);
            }
        });
        let offline = make().render(audio.len(), 137).unwrap();
        assert_eq!(audio, offline.frames, "{route:?}");
        let mut hidden = step.clone();
        hidden["suppressRead"] = json!(true);
        let reference = via(route, 85, 0.8, Some(hidden), 48000)
            .render(audio.len(), 113)
            .unwrap();
        assert!(
            audio[..1500].iter().flatten().any(|v| v.abs() > 0.01),
            "{route:?}"
        );
        assert!(
            reference.frames[1500..3000]
                .iter()
                .flatten()
                .any(|v| v.abs() > 0.001)
        );
        assert_eq!(audio[..1500], reference.frames[..1500]);
        assert!(
            audio[1500..3000].iter().flatten().all(|v| *v == 0.),
            "{route:?}"
        );
        assert_eq!(audio[3000..], reference.frames[3000..]);
        live.seek(0);
        let mut restarted = vec![[0.; 2]; audio.len()];
        for block in restarted.chunks_mut(121) {
            live.process(block);
        }
        assert_eq!(audio, restarted, "{route:?}");
    }
}

#[test]
fn mapped_and_direct_decay_keep_the_same_tail_as_the_saved_kit() {
    for rate in [44100, 48000, 96000] {
        for route in ROUTES {
            let expected = via(route, 1, 1., None, rate).duration_frames();
            let dry = via(route, 1, 0., None, rate).duration_frames();
            assert!(expected > dry + u64::from(rate));
            for (parameter, id, initial, value) in [(1, "v0_decay", 0., 1.), (86, "macro2", 1., 0.)]
            {
                let mut active = via(route, parameter, initial, Some(lane(id, value)), rate);
                assert_eq!(active.duration_frames(), expected, "{rate} {route:?} {id}");
                if rate == 48000 {
                    let audio = active.render(expected as usize, 113).unwrap();
                    assert!(
                        audio.frames[dry as usize..]
                            .iter()
                            .flatten()
                            .any(|v| v.abs() > 0.0001),
                        "{route:?} {id}"
                    );
                    assert!(audio.frames.last().unwrap().iter().all(|v| v.abs() < 1e-5));
                }
            }
        }
    }
}

#[test]
fn snare_punch_and_macro_reverb_tail_follow_their_own_pad() {
    let mut bytes = kit();
    for (index, value) in [(8, 1.), (9, 1.)] {
        bytes = with_parameter_value(12, Some(&bytes), index, value).unwrap();
    }
    let long = with_parameter_value(12, Some(&bytes), 9, 0.).unwrap();
    let length = |state: &[u8], lanes: Vec<Value>| song(12, state, lanes, 48000).duration_frames();
    assert!(length(&long, vec![]) > length(&bytes, vec![]));
    assert_eq!(
        length(&bytes, vec![lane("v1_punch", 0.)]),
        length(&long, vec![])
    );

    let at = bytes.windows(4).position(|w| w == b"RMC1").unwrap();
    bytes.truncate(at);
    bytes.extend(b"RFX1");
    bytes.push(1);
    bytes.extend(2_u32.to_le_bytes()); // Reverb
    bytes.extend([0, 1, 0, 0, 0]);
    bytes.extend(0_f32.to_le_bytes());
    bytes.extend([0; 7 + 4]);
    bytes.extend(b"RMC1");
    bytes.extend(
        [1, 0, 0, 0, 0, 0, 1_f32.to_bits(), 0]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    bytes.extend([0; 32]);
    let wet = with_parameter_value(12, Some(&bytes), 85, 0.75).unwrap();
    assert!(length(&wet, vec![]) > length(&bytes, vec![]) + 48000);
    assert_eq!(
        length(&bytes, vec![lane("macro1", 0.75)]),
        length(&wet, vec![])
    );
    let mut live = song(12, &bytes, vec![lane("macro1", 0.75)], 48000);
    let mut audio = [[0.; 2]; 256];
    allocator::assert_no_heap(|| live.process(&mut audio));
    assert!(audio.iter().flatten().any(|v| v.abs() > 0.001));
}

#[test]
fn swung_bank_lane_uses_the_sixteenth_grid_even_when_seeking_into_the_delay() {
    let mut bytes = with_parameter_value(12, Some(&kit()), 5, 0.).unwrap();
    // Only bank B has a snare on step two.
    let snare = 4 + 95 * 4 + 4 + (8 * 16 + 16 + 1) * 3;
    bytes[snare..snare + 3].copy_from_slice(&[1, 196, 0]);
    for (before, after, audible) in [(0., 1. / 3., false), (1. / 3., 0., true)] {
        let mut bank = lane("bank", before);
        bank["points"] = json!([{"beat":0.,"value":before},
            {"beat":0.3125,"value":before},{"beat":0.3125,"value":after}]);
        let mut renderer = song(12, &bytes, vec![lane("swing", 1.), bank], 48000);
        for start in [0, 8000] {
            renderer.seek(start);
            let notes = renderer.render(9600 - start as usize, 73).unwrap();
            let at = notes.frames.iter().position(|f| f[0].abs() > 0.0001);
            assert_eq!(
                at,
                audible.then_some(9000 - start as usize),
                "{start} {before}"
            );
        }
    }
}

#[test]
fn a_macro_can_release_frozen_reverb_after_the_clip_has_ended() {
    let mut bytes = with_parameter_value(12, None, 1, 0.).unwrap();
    bytes[4 + 95 * 4 + 4..].fill(0);
    bytes.extend(b"RFX1");
    bytes.push(1);
    bytes.extend(2_u32.to_le_bytes()); // Reverb
    bytes.extend([0; 5 + 7 + 4]);
    bytes.extend(b"RMC1");
    bytes.extend(
        [1, 0, 0, 0, 11, 0, 1_f32.to_bits(), 0]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    bytes.extend([0; 32]);
    let dry = song(12, &bytes, vec![], 48000).duration_frames();
    let mut freeze = lane("macro1", 0.);
    freeze["points"] = json!([{"beat":0.,"value":0.},{"beat":0.125,"value":0.},
        {"beat":0.125,"value":1.},{"beat":16.,"value":1.},{"beat":16.,"value":0.}]);
    let release = 16 * 24_000;
    for saved in [0., 1.] {
        let kit = with_parameter_value(12, Some(&bytes), 85, saved).unwrap();
        for route in [Route::Chain, Route::Macro, Route::Nested] {
            let playback = route_kit(kit.clone(), route, 85, saved, Some(freeze.clone()), 48000);
            assert_eq!(
                playback.duration_frames(),
                release + dry - 6000,
                "{route:?}"
            );
        }
        let mut playback = song(12, &kit, vec![freeze.clone()], 48000);
        assert_eq!(playback.duration_frames(), release + dry - 6000);
        let mut block = [[0.; 2]; 256];
        let mut level = 0_f32;
        allocator::assert_no_heap(|| {
            for frame in (0..release + 4096).step_by(256) {
                playback.process(&mut block);
                if frame >= release {
                    level = block.iter().flatten().fold(level, |p, v| p.max(v.abs()));
                }
            }
        });
        assert!(level > 1e-6, "{level}");
    }
}
